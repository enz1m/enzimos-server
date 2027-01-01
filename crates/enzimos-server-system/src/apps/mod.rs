//! Apps from the signed catalogue, run with Docker.

pub(crate) mod back;
pub mod backup;
pub(crate) mod boundary;
pub mod catalogue;
pub mod containers;
pub mod custom;
mod data;
pub(crate) mod models;
pub(crate) mod resume;
pub mod runtime;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use enzimos_server_apps::catalogue::{Catalogue, Entry};
use enzimos_server_apps::policy::{ALLOWED_CAPABILITIES, RESERVED_PORTS};
use enzimos_server_apps::schema::{Access, GpuUse, Permissions, Protocol, StorageKind};
use enzimos_server_apps::{
    AdvancedConfig, App, ExtraMount, Install, MEDIA_FOLDER_ROLES, MountSourceKind,
    NetworkModeOverride, ResolvedMount, policy, render,
};
use enzimos_server_protocol::{
    AppDetails, AppFolder, AppPermissions, AppStorage, AppUpdatePolicy, AppsOverview, CatalogueApp,
    InstalledApp, NewerApp, PoolKind,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::operation::Refusal;
use crate::provider::{ProgressFn, Provider, RunFuture};
use crate::query::Query;
use crate::storage::smart_pools::app_folders;
use crate::storage::state::StateFiles;
use crate::storage::{POOL_ROOT, param_str, run, try_run};

pub const APPS_USER: &str = "enzimos-apps";
const SHARE_GROUP: &str = "enzimos-shares";
const MAX_APP_MEMORY_MB: u64 = 65_536;

fn block<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Handle::current().block_on(future)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub id: String,
    pub name: String,
    pub version: String,
    /// The digest of the installed `app.toml`.
    pub sha256: String,
    /// The sequence of the catalogue it came from; 0 if that isn't known.
    #[serde(default)]
    pub catalogue: u64,
    pub pool: String,
    pub dataset: String,
    pub data_path: String,
    pub storage: BTreeMap<String, String>,
    pub shares: BTreeMap<String, String>,
    pub gpu: bool,
    #[serde(default)]
    pub coral: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_address: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_network: Option<String>,
    pub web_port: Option<u16>,
    pub secrets: BTreeMap<String, String>,
    /// The first password came with an update, so the app may not use it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub password_added: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_overrides: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(default)]
    pub update_policy: AppUpdatePolicy,
    #[serde(default, skip_serializing_if = "AdvancedConfig::is_empty")]
    pub advanced: AdvancedConfig,
    /// Tells this installation's backups from those of another one with the same app. Kept when
    /// it moves or is set up again on its own data. Older installations have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
}

/// Whether version `a` is higher than `b`, by their leading numbers only.
fn higher_version(a: &str, b: &str) -> bool {
    let numbers = |version: &str| -> Vec<u64> {
        version
            .trim_start_matches('v')
            .split(|c: char| !c.is_ascii_digit() && c != '.')
            .next()
            .unwrap_or_default()
            .split('.')
            .map_while(|n| n.parse().ok())
            .collect()
    };
    let (a, b) = (numbers(a), numbers(b));
    !b.is_empty() && a > b
}

impl Installed {
    fn first_password(&self) -> Option<&str> {
        self.secrets
            .get(self.first_password_key())
            .map(String::as_str)
    }

    fn first_password_key(&self) -> &'static str {
        if self.id == "kopia" {
            "server_password"
        } else {
            "admin"
        }
    }

    pub(crate) fn without_data(&self, template: &App) -> bool {
        template.storage.is_empty()
            && self.storage.is_empty()
            && self.effective_advanced().extra_mounts.is_empty()
    }

    /// Whether `entry` updates this app. Its catalogue must be a later one:
    /// the held catalogue can also go back, for example to the installed copy.
    fn updated_by(&self, entry: &Entry) -> bool {
        entry.template.sha256 != self.sha256
            && if self.catalogue > 0 {
                entry.sequence > self.catalogue
            } else {
                higher_version(&entry.version, &self.version)
            }
    }

    fn ahead_of(&self, entry: &Entry) -> bool {
        self.newer_than(&entry.version, entry.sequence)
    }

    fn newer_than(&self, version: &str, catalogue: u64) -> bool {
        if self.version == version {
            false
        } else if self.catalogue > 0 && catalogue > 0 {
            self.catalogue > catalogue
        } else {
            higher_version(&self.version, version)
        }
    }

    /// Returns the effective [`AdvancedConfig`], merging legacy top-level
    /// `env_overrides` and `memory_mb` fields when present.
    pub fn effective_advanced(&self) -> AdvancedConfig {
        let mut adv = self.advanced.clone();
        if adv.env.is_empty() && !self.env_overrides.is_empty() {
            adv.env = self.env_overrides.clone();
        }
        if adv.memory_mb.is_none() && self.memory_mb.is_some() {
            adv.memory_mb = self.memory_mb;
        }
        adv
    }
}

#[derive(Clone)]
pub struct Apps {
    pub state: PathBuf,
    pub storage: StateFiles,
}

impl Apps {
    pub fn system(storage: StateFiles) -> Self {
        Self {
            state: PathBuf::from("/var/lib/enzimos-server-system/apps"),
            storage,
        }
    }

    pub fn client(&self) -> catalogue::Client {
        catalogue::Client::new(&self.state, crate::settings::apps())
    }

    fn dir(&self, id: &str) -> PathBuf {
        self.state.join("installed").join(id)
    }

    pub(crate) fn known(&self, id: &str) -> bool {
        self.dir(id).exists()
    }

    /// Tells one installation of an app from a later one with the same ID.
    pub(crate) fn installation(&self, id: &str) -> Option<String> {
        use std::os::unix::fs::MetadataExt;
        let dir = std::fs::metadata(self.dir(id)).ok()?;
        let created = dir
            .created()
            .ok()?
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(format!("{}-{}", dir.ino(), created.as_nanos()))
    }

    fn kept_record(&self, dataset: &str, path: &str) -> Result<PathBuf, Refusal> {
        use sha2::Digest;
        // A fresh data directory can have the same pool, name and inode.
        let key = format!("{dataset}:{}", data::identity(path)?);
        let digest = sha2::Sha256::digest(key);
        Ok(self
            .state
            .join("kept")
            .join(data_encoding::HEXLOWER.encode(&digest)))
    }

    fn compose_file(&self, id: &str) -> PathBuf {
        self.dir(id).join("compose.json")
    }

    pub fn installed(&self) -> Vec<(Installed, App)> {
        self.scan_installed(|_| {})
    }

    pub(crate) fn scan_installed(&self, mut missed: impl FnMut(&str)) -> Vec<(Installed, App)> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.state.join("installed"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let id = entry.file_name().to_string_lossy().into_owned();
            if let Some(found) = self.read(&id) {
                out.push(found);
            } else if !id.starts_with('.') {
                missed(&id);
            }
        }
        out.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        out
    }

    /// A settings backup and a storage change both need every installation,
    /// even if Docker or a saved catalogue template is unavailable.
    pub(crate) fn installation_records(&self) -> Result<Vec<Installed>, Refusal> {
        let mut records = Vec::new();
        let fail = |e: std::io::Error| Refusal("state-unreadable", e.to_string());
        let entries = match std::fs::read_dir(self.state.join("installed")) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(records),
            Err(e) => return Err(fail(e)),
        };
        for entry in entries {
            let path = entry.map_err(fail)?.path().join("install.json");
            let unreadable = || {
                Refusal(
                    "state-unreadable",
                    format!("Cannot read {}", path.display()),
                )
            };
            let bytes = std::fs::read(&path).map_err(|_| unreadable())?;
            let app: Installed = serde_json::from_slice(&bytes).map_err(|_| unreadable())?;
            records.push(app);
        }
        records.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(records)
    }

    pub(crate) fn check_bindings(
        &self,
        share: Option<(&str, Option<&str>)>,
        dataset: Option<&Path>,
    ) -> Result<(), Refusal> {
        for app in self.installation_records()? {
            let changes_share = share.is_some_and(|(name, new_path)| {
                app.shares.iter().any(|(key, bound)| {
                    bound == name
                        && (new_path.is_none()
                            || app.storage.get(key).map(String::as_str) != new_path)
                }) || app
                    .advanced
                    .extra_mounts
                    .iter()
                    .any(|m| m.source_kind == MountSourceKind::Share && m.source == name)
            });
            if changes_share
                || dataset.is_some_and(|root| {
                    app.storage
                        .values()
                        .chain([&app.data_path])
                        .any(|path| Path::new(path).starts_with(root))
                })
            {
                return Err(Refusal(
                    "app-storage",
                    format!(
                        "Reconfigure or remove {} before changing its storage",
                        app.name
                    ),
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn using_folders(&self, folders: &[&str], removed: Option<&str>) -> Vec<String> {
        self.installed()
            .into_iter()
            .filter(|(app, _)| Some(app.pool.as_str()) != removed)
            .filter(|(app, _)| {
                app.shares
                    .values()
                    .filter_map(|c| app_folders::chosen(c))
                    .any(|id| folders.contains(&id))
            })
            .map(|(app, _)| app.name)
            .collect()
    }

    fn read(&self, id: &str) -> Option<(Installed, App)> {
        let dir = self.dir(id);
        let installed: Installed =
            serde_json::from_slice(&std::fs::read(dir.join("install.json")).ok()?).ok()?;
        let app = enzimos_server_apps::parse(&std::fs::read_to_string(dir.join("app.toml")).ok()?)
            .ok()?;
        Some((installed, app))
    }

    /// The entry that updates an installed app, and otherwise the app with the
    /// catalogue's texts. New texts alone aren't an update.
    fn offered<'e>(
        &self,
        installed: &Installed,
        app: App,
        entry: Option<&'e Entry>,
    ) -> (Option<&'e Entry>, App) {
        let Some(entry) = entry.filter(|e| installed.updated_by(e)) else {
            return (None, app);
        };
        match self.client().held_app(entry) {
            Some(new) if new.differs_only_in_texts(&app) => (None, new),
            _ => (Some(entry), app),
        }
    }

    /// Whether the first password came with an update. Updates by older
    /// servers left that only in the files kept from before.
    fn password_added(&self, installed: &Installed) -> bool {
        installed.password_added
            || installed.first_password().is_some()
                && std::fs::read(self.dir(&installed.id).join("previous/install.json"))
                    .ok()
                    .and_then(|body| serde_json::from_slice::<Installed>(&body).ok())
                    .is_some_and(|previous| previous.first_password().is_none())
    }

    fn require_data(&self, app: &Installed) -> Result<(), Refusal> {
        let destroyed =
            crate::storage::smart_pools::workloads::destroyed_homes([app.pool.as_str()]);
        match destroyed.get(&app.pool) {
            Some(pool) => Err(Refusal("app-storage", data_deleted(&app.name, pool))),
            None => self.storage.require_open(&app.dataset),
        }
    }

    /// Apps with no data mounts still need an empty dataset for update snapshots.
    /// Record the new location first so an interrupted creation can be retried.
    fn ensure_empty_dataset(&self, app: &mut Installed, template: &App) -> Result<(), Refusal> {
        if !app.without_data(template)
            || Path::new(&app.data_path)
                .try_exists()
                .map_err(|e| Refusal("app-storage", e.to_string()))?
        {
            return Ok(());
        }
        let Some(pool) = Self::docker_root()
            .as_deref()
            .and_then(docker_home)
            .map(str::to_owned)
        else {
            return Ok(());
        };
        if pool != app.pool {
            use crate::storage::smart_pools::workloads;
            let deleted = if workloads::is_alias(&app.pool) {
                workloads::destroyed_home(&app.pool)
            } else {
                !self
                    .storage
                    .durable_checked()?
                    .pools
                    .iter()
                    .any(|p| p.name == app.pool)
            };
            if !deleted {
                return Ok(());
            }
        }
        if backup::Moving::pending(self, &app.id)
            || backup::unsettled(&self.state, &format!("app:{}", app.id))
        {
            return Err(Refusal(
                "app-storage",
                format!("Finish moving or restoring {} first.", app.name),
            ));
        }
        docker_storage(self, &pool)?;
        let dataset = format!("{pool}/app-{}", app.id);
        let path = format!("{POOL_ROOT}/{dataset}");
        if pool != app.pool {
            if Path::new(&path)
                .try_exists()
                .map_err(|e| Refusal("app-storage", e.to_string()))?
            {
                return Err(Refusal("name-taken", format!("{dataset} exists")));
            }
            app.pool = pool.clone();
            app.dataset = dataset.clone();
            app.data_path = path.clone();
            write_private(
                &self.dir(&app.id).join("install.json"),
                &serde_json::to_vec_pretty(app).expect("json"),
            )?;
        }
        create_dataset(self, &pool, &dataset, &path)
    }

    fn save(&self, installed: &Installed, template: &[u8], compose: &Value) -> Result<(), Refusal> {
        let dir = self.dir(&installed.id);
        private_dir(&dir)?;
        write_private(&dir.join("app.toml"), template)?;
        write_private(
            &dir.join("compose.json"),
            &serde_json::to_vec_pretty(compose).expect("json"),
        )?;
        write_private(
            &dir.join("install.json"),
            &serde_json::to_vec_pretty(installed).expect("json"),
        )
    }

    pub(crate) fn entry(&self, id: &str) -> Result<Entry, Refusal> {
        let catalogue = self.client().held()?;
        if catalogue.newer.iter().any(|a| a.id == id) {
            return Err(Refusal(
                "app-needs-newer-server",
                format!("{id} needs a newer enzimOS Server"),
            ));
        }
        catalogue
            .get(id)
            .cloned()
            .ok_or_else(|| Refusal("not-found", format!("{id} is not in the catalogue")))
    }
}

fn private_dir(dir: &Path) -> Result<(), Refusal> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir).map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| Refusal("state-write-failed", e.to_string()))
}

fn write_private(path: &Path, body: &[u8]) -> Result<(), Refusal> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let fail =
        |e: std::io::Error| Refusal("state-write-failed", format!("{}: {e}", path.display()));
    let temporary = path.with_extension("tmp");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(fail)?;
    file.write_all(body)
        .and_then(|()| file.sync_all())
        .map_err(fail)?;
    std::fs::rename(&temporary, path).map_err(fail)?;
    // Without this, a power cut can bring the earlier file back.
    let parent = path.parent().unwrap_or(Path::new("/"));
    std::fs::File::open(parent)
        .and_then(|dir| dir.sync_all())
        .map_err(fail)
}

fn permissions_view(p: &Permissions, app: Option<&App>) -> AppPermissions {
    AppPermissions {
        storage: p
            .storage
            .iter()
            .map(|(key, (kind, access))| AppStorage {
                key: key.clone(),
                kind: if *kind == StorageKind::Share {
                    "share"
                } else {
                    "data"
                }
                .into(),
                access: if *access == Access::Rw { "rw" } else { "ro" }.into(),
                label: app
                    .and_then(|a| a.storage.get(key))
                    .map(|s| s.label.clone())
                    .unwrap_or_else(|| key.clone()),
                suggested_share: app
                    .and_then(|a| a.storage.get(key))
                    .and_then(|s| s.suggested_share.clone()),
            })
            .collect(),
        gpu: match p.gpu {
            GpuUse::None => "none",
            GpuUse::Optional => "optional",
            GpuUse::Required => "required",
        }
        .into(),
        coral: match p.coral {
            GpuUse::None => None,
            GpuUse::Optional => Some("optional".into()),
            GpuUse::Required => Some("required".into()),
        },
        host_network: p.host_network,
        macvlan: p.macvlan.then_some(true),
        vpn_tunnel: p.vpn_tunnel.then_some(true),
        lan_ports: p
            .lan_ports
            .iter()
            .map(|(port, proto)| {
                format!(
                    "{port}/{}",
                    if *proto == Protocol::Udp {
                        "udp"
                    } else {
                        "tcp"
                    }
                )
            })
            .collect(),
        capabilities: p.capabilities.clone(),
        ai: p.ai,
    }
}

fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_else(|_| "server".into())
}

fn web_url(app: &App, port: Option<u16>) -> Option<String> {
    let web = app.web.as_ref()?;
    port?;
    Some(url_for(&hostname(), &app.id, &web.path))
}

fn plain_url(app: &App, port: Option<u16>) -> Option<String> {
    if enzimos_server_apps::needs_https(&app.id) {
        return None;
    }
    let web = app.web.as_ref()?;
    Some(plain_url_for(&hostname(), port?, &web.path))
}

/// Where people open an app: its own HTTPS name on the home network, which
/// the dashboard's API serves with a certificate from the server's CA. An
/// interface at the root is the bare origin: apps use this as their own
/// address, and some (Django's CORS checks) refuse an origin with a path.
pub fn url_for(host: &str, app: &str, path: &str) -> String {
    let path = if path == "/" { "" } else { path };
    format!("https://{host}-{app}.local{path}")
}

pub fn plain_url_for(host: &str, port: u16, path: &str) -> String {
    let path = if path == "/" { "" } else { path };
    format!("http://{host}.local:{port}{path}")
}

const APP_POOL_FILE: &str = "new-app-pool.json";

/// Only a matching filesystem can inherit the preference. A pool name may be reused.
fn app_pool_id(pool: &crate::storage::state::ManagedPool) -> Option<String> {
    // A Smart home carries its backing area UUID in the same field.
    match pool.kind {
        PoolKind::Btrfs if !pool.uuid.is_empty() => Some(format!("btrfs:{}", pool.uuid)),
        PoolKind::Zfs if !pool.pool_guid.is_empty() => Some(format!("zfs:{}", pool.pool_guid)),
        _ => None,
    }
}

impl Apps {
    fn app_pool_preference(&self) -> (Option<String>, Option<String>) {
        let saved = std::fs::read(self.state.join(APP_POOL_FILE)).ok();
        let Some((id, label)) =
            saved.and_then(|s| serde_json::from_slice::<(String, String)>(&s).ok())
        else {
            return (None, None);
        };
        let pool = self.storage.workloads().pools.into_iter().find(|p| {
            app_pool_id(p).as_ref() == Some(&id) && self.storage.require_open(&p.name).is_ok()
        });
        match pool {
            Some(p) => (Some(p.name), None),
            None => (None, Some(label)),
        }
    }

    fn set_app_pool(&self, name: &str) -> Result<(), Refusal> {
        use crate::storage::smart_pools::workloads;
        let saved = if name.is_empty() {
            Value::Null
        } else {
            let id = self
                .storage
                .workloads_checked()?
                .pools
                .iter()
                .find(|p| p.name == name)
                .and_then(app_pool_id)
                .ok_or_else(|| Refusal("pool-not-found", name.into()))?;
            self.storage.require_open(name)?;
            let label = workloads::model_home(name)
                .map(|h| h.0)
                .unwrap_or_else(|| name.into());
            json!([id, label])
        };
        std::fs::create_dir_all(&self.state)
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
        write_private(
            &self.state.join(APP_POOL_FILE),
            saved.to_string().as_bytes(),
        )
    }
}

const WEB_PORTS_FILE: &str = "web-ports-closed";

impl Apps {
    pub fn plain_web_ports(&self) -> bool {
        !self.state.join(WEB_PORTS_FILE).exists()
    }

    fn set_plain_web_ports(&self, open: bool) -> Result<(), Refusal> {
        let path = self.state.join(WEB_PORTS_FILE);
        let result = if open {
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        } else {
            std::fs::create_dir_all(&self.state).and_then(|()| std::fs::write(&path, b""))
        };
        result.map_err(|e| Refusal("state-write-failed", e.to_string()))
    }
}

/// Web ports of apps on the host network: Docker does not publish these, so
/// while plain web ports are closed the server closes them itself (and
/// opens them in its firewall zone when an administrator runs firewalld).
fn host_network_web_ports(apps: &Apps) -> Vec<u16> {
    apps.installed()
        .into_iter()
        .filter_map(|(installed, app)| {
            let host = app.network.host.as_ref()?;
            let web = app.web.as_ref()?;
            (web.service == host.service).then_some(installed.web_port?)
        })
        .collect()
}

/// The nftables table that keeps host-network apps' web ports off the home
/// network while plain web ports are closed. The server runs no firewall by
/// default, so the apps feature guards these ports itself.
pub const GUARD_TABLE: &str = "enzimos-server-apps";

/// The nftables script for the guard: replace the table, then drop TCP to `ports` unless it comes
/// from this machine or a container bridge. No ports: just remove the table.
pub fn guard_script(ports: &[u16]) -> String {
    let mut script = format!("add table inet {GUARD_TABLE}\ndelete table inet {GUARD_TABLE}\n");
    if ports.is_empty() {
        return script;
    }
    let list = ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    script.push_str(&format!(
        "table inet {GUARD_TABLE} {{\n  chain input {{\n    type filter hook input priority -10; policy accept;\n    \
         iifname \"lo\" accept\n    iifname \"docker*\" accept\n    iifname \"br-*\" accept\n    \
         tcp dport {{ {list} }} drop\n  }}\n}}\n"
    ));
    script
}

/// Applies the guard for the current apps and setting. Also run when the
/// service starts: nftables rules do not survive a restart.
pub fn guard_host_ports(apps: &Apps) {
    let closed: Vec<u16> = if apps.plain_web_ports() {
        Vec::new()
    } else {
        host_network_web_ports(apps)
    };
    let script = guard_script(&closed);
    let applied = std::process::Command::new("nft")
        .args(["-f", "-"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .expect("stdin")
                .write_all(script.as_bytes())?;
            child.wait_with_output()
        });
    match applied {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            tracing::error!(stderr = %String::from_utf8_lossy(&out.stderr), "cannot guard apps' web ports")
        }
        Err(e) => tracing::error!(%e, "cannot guard apps' web ports"),
    }
}

/// Closes host-network apps' web ports while plain web ports are closed, and
/// keeps an administrator's firewalld zone in step.
fn sync_firewall(apps: &Apps) {
    guard_host_ports(apps);
    let open = apps.plain_web_ports();
    let wanted: Vec<u16> = if open {
        host_network_web_ports(apps)
    } else {
        Vec::new()
    };
    let active = try_run("systemctl", &["is-active", "--quiet", "firewalld.service"]).is_some();
    let listed = if active {
        try_run(
            "firewall-cmd",
            &["--permanent", "--zone=enzimos-server", "--list-ports"],
        )
    } else {
        try_run(
            "firewall-offline-cmd",
            &["--zone=enzimos-server", "--list-ports"],
        )
    }
    .unwrap_or_default();
    let current: Vec<String> = listed.split_whitespace().map(str::to_owned).collect();
    let change = |flag: String| {
        if active {
            let _ = try_run("firewall-cmd", &["--zone=enzimos-server", &flag]);
            let _ = try_run(
                "firewall-cmd",
                &["--permanent", "--zone=enzimos-server", &flag],
            );
        } else {
            let _ = try_run("firewall-offline-cmd", &["--zone=enzimos-server", &flag]);
        }
    };
    for port in &wanted {
        let entry = format!("{port}/tcp");
        if !current.contains(&entry) {
            change(format!("--add-port={entry}"));
        }
    }
    for entry in current {
        let port = entry
            .strip_suffix("/tcp")
            .and_then(|p| p.parse::<u16>().ok());
        if port.is_some_and(|p| p >= 1024 && !wanted.contains(&p)) {
            change(format!("--remove-port={entry}"));
        }
    }
}

fn gpu_available() -> bool {
    std::fs::read_dir("/dev/dri")
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
}

fn nvidia_available() -> bool {
    Path::new("/dev/nvidiactl").exists()
}

fn available_vpn_apps(apps: &Apps) -> Vec<String> {
    apps.installed()
        .into_iter()
        .filter(|(_, app)| app.network.vpn_tunnel.is_some())
        .map(|(inst, _)| inst.id)
        .collect()
}

fn resolve_vpn_container(apps: &Apps, vpn_app: &str) -> Result<String, Refusal> {
    let (_, app) = apps.read(vpn_app).ok_or_else(|| {
        Refusal(
            "not-found",
            format!("VPN tunnel app '{vpn_app}' is not installed"),
        )
    })?;
    let vpn = app.network.vpn_tunnel.as_ref().ok_or_else(|| {
        Refusal(
            "policy",
            format!("app '{vpn_app}' is not a VPN tunnel container"),
        )
    })?;
    Ok(format!("{}-{}-1", runtime::project(vpn_app), vpn.service))
}

fn parse_advanced(params: &Value) -> Result<AdvancedConfig, Refusal> {
    let mut adv: AdvancedConfig = if params.get("advanced").is_some_and(|v| !v.is_null()) {
        serde_json::from_value(params["advanced"].clone())
            .map_err(|e| Refusal("request-invalid", format!("invalid advanced settings: {e}")))?
    } else {
        AdvancedConfig::default()
    };
    if adv.web_port.is_none()
        && let Some(p) = params["webPort"]
            .as_u64()
            .and_then(|p| u16::try_from(p).ok())
    {
        adv.web_port = Some(p);
    }
    if adv.memory_mb.is_none()
        && let Some(m) = params["memoryMb"].as_u64()
    {
        adv.memory_mb = Some(m);
    }
    if adv.env.is_empty()
        && let Ok(env) = serde_json::from_value::<BTreeMap<String, String>>(params["env"].clone())
    {
        adv.env = env;
    }
    Ok(adv)
}

/// Adds the digest a chosen image tag has now, so that a tag moved later
/// cannot replace the reviewed image.
fn pin_image(
    advanced: &mut AdvancedConfig,
    digest: impl Fn(&str) -> Result<String, String>,
) -> Result<(), Refusal> {
    if let Some(image) = &mut advanced.image
        && !image.contains('@')
    {
        let digest =
            digest(image).map_err(|e| Refusal("request-invalid", format!("{image}: {e}")))?;
        *image = format!("{image}@{digest}");
    }
    Ok(())
}

fn parse_create_shares(params: &Value) -> Result<Vec<String>, Refusal> {
    let names: Vec<String> = if params.get("createShares").is_some_and(|v| !v.is_null()) {
        serde_json::from_value(params["createShares"].clone())
            .map_err(|e| Refusal("request-invalid", format!("invalid createShares: {e}")))?
    } else {
        Vec::new()
    };
    for name in &names {
        if !crate::storage::valid_name(name) || !MEDIA_FOLDER_ROLES.contains(&name.as_str()) {
            return Err(Refusal(
                "policy",
                format!(
                    "share '{name}' cannot be auto-created; only standard media folders ({}) may be auto-created",
                    MEDIA_FOLDER_ROLES.join(", ")
                ),
            ));
        }
    }
    Ok(names)
}

fn validate_create_shares(apps: &Apps, pool: &str, names: &[String]) -> Result<(), Refusal> {
    let durable = apps.storage.workloads();
    for name in names {
        if !MEDIA_FOLDER_ROLES.contains(&name.as_str()) {
            return Err(Refusal(
                "policy",
                format!("share '{name}' is not a standard media folder"),
            ));
        }
        let dataset = format!("{pool}/{name}");
        if boundary::reserved(&dataset) {
            return Err(Refusal(
                "app-storage",
                format!("dataset '{dataset}' is reserved and cannot be used as a share"),
            ));
        }
        apps.storage.require_open(&dataset)?;
        if durable.shares.iter().any(|s| s.name == *name) {
            continue;
        }
        let path = format!("{POOL_ROOT}/{dataset}");
        if Path::new(&path).exists() {
            return Err(Refusal(
                "name-taken",
                format!("'{path}' already exists and is not a registered share"),
            ));
        }
    }
    Ok(())
}

const STAGED_ENV_TTL: Duration = Duration::from_secs(900);

fn sweep_staged_env(dir: &Path, ttl: Duration) {
    let now = std::time::SystemTime::now();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age >= ttl) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn discard_staged_env(apps: &Apps, plan: &Value) {
    let Some(token) = plan["envToken"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    if token.bytes().all(|b| b.is_ascii_alphanumeric()) {
        let _ = std::fs::remove_file(apps.state.join("staged-env").join(token));
    }
}

fn stage_env_secrets(
    apps: &Apps,
    env: &BTreeMap<String, String>,
) -> Result<Option<String>, Refusal> {
    let dir = apps.state.join("staged-env");
    sweep_staged_env(&dir, STAGED_ENV_TTL);
    if env.is_empty() {
        return Ok(None);
    }
    private_dir(&dir)?;
    let token = random_secret()?;
    let bytes = serde_json::to_vec(env).map_err(|e| Refusal("internal", e.to_string()))?;
    write_private(&dir.join(&token), &bytes)?;
    Ok(Some(token))
}

fn take_staged_env(apps: &Apps, plan: &Value) -> Result<BTreeMap<String, String>, Refusal> {
    let dir = apps.state.join("staged-env");
    sweep_staged_env(&dir, STAGED_ENV_TTL);
    let Some(token) = plan["envToken"].as_str().filter(|s| !s.is_empty()) else {
        return Ok(BTreeMap::new());
    };
    if !token.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err(Refusal("plan-invalid", "invalid envToken".into()));
    }
    let path = dir.join(token);
    let bytes = std::fs::read(&path).map_err(|_| {
        Refusal(
            "plan-expired",
            "staged environment values expired; review again".into(),
        )
    })?;
    let _ = std::fs::remove_file(&path);
    serde_json::from_slice(&bytes).map_err(|e| Refusal("plan-invalid", e.to_string()))
}

fn advanced_hash(adv: &AdvancedConfig) -> String {
    use sha2::Digest;
    let bytes = serde_json::to_vec(adv).unwrap_or_default();
    sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Resolves extra mounts (shares, Smart Pool folders, external disks) to validated host paths
/// without ever granting access outside the chosen folder or following symlinks.
fn resolve_extra_mounts(
    apps: &Apps,
    mounts: &[ExtraMount],
    create_shares: &[String],
    pool: Option<&str>,
    create_subpaths: bool,
) -> Result<Vec<ResolvedMount>, Refusal> {
    if mounts.is_empty() {
        return Ok(Vec::new());
    }
    let durable = apps.storage.workloads();
    let runtime = apps.storage.runtime();
    let mut resolved = Vec::with_capacity(mounts.len());
    for m in mounts {
        let mut planned_new_share = false;
        let (base_path, base_ro) = match m.source_kind {
            MountSourceKind::Share => {
                let durable_share = durable.shares.iter().find(|s| s.name == m.source);
                let imported = runtime
                    .imports
                    .iter()
                    .flat_map(|i| &i.shares)
                    .find(|s| s.name == m.source);
                match (durable_share, imported) {
                    (Some(s), _) => (s.path.clone(), s.read_only),
                    (None, Some(s)) => (s.path.clone(), true),
                    (None, None)
                        if create_shares.iter().any(|c| c == &m.source)
                            && let Some(p) = pool =>
                    {
                        planned_new_share = true;
                        (format!("{POOL_ROOT}/{p}/{}", m.source), false)
                    }
                    _ => {
                        return Err(Refusal(
                            "not-found",
                            format!("no share named '{}'", m.source),
                        ));
                    }
                }
            }
            MountSourceKind::External => crate::storage::mounts::mounted(&apps.storage, &m.source)
                .ok_or_else(|| {
                    Refusal(
                        "not-found",
                        format!("external mount '{}' is not mounted", m.source),
                    )
                })?,
        };
        if base_ro && !m.read_only {
            return Err(Refusal(
                "read-only",
                format!(
                    "'{}' is read-only and cannot be mounted read-write",
                    m.source
                ),
            ));
        }
        if !planned_new_share {
            let base = Path::new(&base_path);
            let base_fd = crate::safe_fs::open_dir(base).map_err(|e| {
                Refusal(
                    "policy",
                    format!("cannot safely open mount root '{}': {e}", m.source),
                )
            })?;
            if let Some(sub) = m.subpath.as_deref().filter(|s| !s.is_empty()) {
                let rel = Path::new(sub);
                if create_subpaths && !m.read_only {
                    crate::safe_fs::ensure_dirs(&base_fd, rel, 0o2770).map_err(|e| {
                        Refusal(
                            "policy",
                            format!("mount subfolder '{}/{sub}' rejected: {e}", m.source),
                        )
                    })?;
                } else {
                    match crate::safe_fs::open_dir_beneath(&base_fd, rel) {
                        Ok(_) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::NotFound
                                && !m.read_only
                                && !create_subpaths => {}
                        Err(e) => {
                            return Err(Refusal(
                                "policy",
                                format!(
                                    "mount subfolder '{}/{sub}' is not a valid directory (symlinks are refused): {e}",
                                    m.source
                                ),
                            ));
                        }
                    }
                }
            }
        }
        resolved.push(ResolvedMount {
            host_path: base_path,
            subpath: m.subpath.clone().filter(|s| !s.is_empty()),
            target: m.target.clone(),
            read_only: m.read_only || base_ro,
        });
    }
    Ok(resolved)
}

/// Ensures a writable shared folder (such as `downloads`, `movies`, `tv`) has
/// shared `enzimos-shares` group ownership, setgid (`2770`), and default POSIX
/// group ACLs (when `setfacl` is available) so multiple apps can read/write each
/// other's files without granting world access or access outside the folder.
fn prepare_shared_permissions(path: &Path, gid: u32) -> Result<(), Refusal> {
    if !path.is_dir() {
        return Ok(());
    }
    let fd = crate::safe_fs::open_dir(path)
        .map_err(|e| Refusal("command-failed", format!("{}: {e}", path.display())))?;
    let _ = nix::unistd::fchown(&fd, None, Some(nix::unistd::Gid::from_raw(gid)));
    let _ = nix::sys::stat::fchmod(&fd, nix::sys::stat::Mode::from_bits_truncate(0o2770));
    // Best-effort POSIX default ACL so newly created files/subfolders inherit group rwX.
    if let Some(p) = path.to_str() {
        let spec = format!("g:{gid}:rwX,d:g:{gid}:rwX");
        let _ = try_run("setfacl", &["-m", &spec, p]);
    }
    Ok(())
}

/// Creates a shared media folder on `pool` and registers it in durable `shares` if it does not
/// already exist. Refuses reserved datasets and pre-existing non-share directories.
fn ensure_media_share(apps: &Apps, pool: &str, name: &str) -> Result<String, Refusal> {
    if !crate::storage::valid_name(name) || !MEDIA_FOLDER_ROLES.contains(&name) {
        return Err(Refusal(
            "policy",
            format!("share '{name}' is not a standard media folder"),
        ));
    }
    let dataset = format!("{pool}/{name}");
    if boundary::reserved(&dataset) {
        return Err(Refusal(
            "app-storage",
            format!("dataset '{dataset}' is reserved"),
        ));
    }
    apps.storage.require_open(&dataset)?;
    let durable = apps.storage.workloads();
    if let Some(existing) = durable.shares.iter().find(|s| s.name == name) {
        return Ok(existing.path.clone());
    }
    let _name = crate::storage::shares::reserve(&apps.storage, name)?;
    let path = format!("{POOL_ROOT}/{dataset}");
    if Path::new(&path).exists() {
        return Err(Refusal(
            "name-taken",
            format!("'{path}' already exists and is not a registered share"),
        ));
    }
    create_dataset(apps, pool, &dataset, &path)?;
    boundary::check_share(&apps.storage, Path::new(&path))?;
    let gid = ids(SHARE_GROUP, true)
        .ok_or_else(|| Refusal("internal", format!("no {SHARE_GROUP} group")))?;
    prepare_shared_permissions(Path::new(&path), gid)?;
    apps.storage.update_durable(|s| {
        if !s.shares.iter().any(|sh| sh.name == name) {
            s.shares.push(crate::storage::state::ShareConfig {
                name: name.to_owned(),
                path: path.clone(),
                source: dataset.clone(),
                read_only: false,
                access: Vec::new(),
                groups: vec![],
                nfs: None,
                time_machine: None,
                previous_versions: None,
                recycle_days: 0,
                guest: None,
                folder: false,
            });
        }
        Ok(())
    })?;
    Ok(path)
}

fn ids(name: &str, group: bool) -> Option<u32> {
    if group {
        nix::unistd::Group::from_name(name)
            .ok()
            .flatten()
            .map(|g| g.gid.as_raw())
    } else {
        nix::unistd::User::from_name(name)
            .ok()
            .flatten()
            .map(|u| u.uid.as_raw())
    }
}

fn listening() -> Vec<u16> {
    try_run("ss", &["-Hltnu"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            l.split_whitespace()
                .nth(4)?
                .rsplit_once(':')?
                .1
                .parse()
                .ok()
        })
        .collect()
}

/// The web interface's port on the server: the app's own when free.
pub fn choose_port(wanted: u16, taken: &[u16]) -> u16 {
    let free = |p: u16| !taken.contains(&p) && !RESERVED_PORTS.contains(&p);
    if free(wanted) {
        return wanted;
    }
    (30000..=39999).find(|p| free(*p)).unwrap_or(wanted)
}

fn random_secret() -> Result<String, Refusal> {
    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| Refusal("internal", e.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// `apps`: `{refresh}`. The catalogue and the installed apps.
pub struct AppsQuery(pub Apps);

impl Query for AppsQuery {
    fn name(&self) -> &'static str {
        "apps"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let apps = &self.0;
        // Name publication depends on installation records, even for
        // stopped apps. It needs neither Docker nor a catalogue refresh.
        if params["routesOnly"] == true {
            let routes: Vec<_> = apps.installed().into_iter().map(|(installed, app)| {
                json!({"webUrl": web_url(&app, installed.web_port), "webPort": installed.web_port})
            }).collect();
            return Ok(json!({"installed": routes}));
        }
        let client = apps.client();
        if params["refresh"] == true {
            client.clone().check_in_background();
        }
        let catalogue_checking = params["refresh"] == true || catalogue::checking();
        let catalogue = client.held();
        let problem = catalogue.as_ref().err().map(|e| e.1.clone());
        let catalogue = catalogue.unwrap_or_default();
        let entries = &catalogue.apps;
        let installs = apps.installed();
        let destroyed = crate::storage::smart_pools::workloads::destroyed_homes(
            installs.iter().map(|(app, _)| app.pool.as_str()),
        );
        let inventory = if params["dashboard"] == true && installs.len() > 1 {
            runtime::Inventory::load()
        } else {
            None
        };
        let installed: Vec<InstalledApp> = installs
            .into_iter()
            .map(|(installed, app)| {
                let services: Vec<String> = app.services.keys().cloned().collect();
                let file = apps.compose_file(&installed.id);
                let status_name = if is_installing(&installed.id) {
                    "installing"
                } else {
                    inventory
                        .as_ref()
                        .filter(|_| file.is_file())
                        .and_then(|rows| rows.status(&installed.id, &services))
                        .unwrap_or_else(|| runtime::status(&installed.id, &file, &services))
                        .name()
                };
                let (newer, app) = apps.offered(
                    &installed,
                    app,
                    entries.iter().find(|e| e.id == installed.id),
                );
                InstalledApp {
                    id: installed.id.clone(),
                    name: app.name.clone(),
                    version: installed.version.clone(),
                    status: status_name.into(),
                    has_first_password: (status_name != "installing"
                        && installed.first_password().is_some())
                    .then_some(true),
                    first_password_added: apps.password_added(&installed).then_some(true),
                    waiting: match status_name {
                        "stopped" => resume::waiting(&installed.id),
                        // Only the services that use the folder are off.
                        "starting" | "unhealthy" => resume::mount_away(&installed.id),
                        "installing" => runtime::waits_for_registry(&installed.id)
                            .then(|| "app-registry".to_owned()),
                        _ => None,
                    },
                    web_url: web_url(&app, installed.web_port),
                    web_port: installed.web_port,
                    plain_url: if apps.plain_web_ports() {
                        plain_url(&app, installed.web_port)
                    } else {
                        None
                    },
                    needs_https: enzimos_server_apps::needs_https(&app.id).then_some(true),
                    dataset: installed.dataset.clone(),
                    pool_destroyed: Some(destroyed.contains_key(&installed.pool)),
                    deleted_pool: (destroyed.get(&installed.pool))
                        .filter(|name| !name.is_empty())
                        .cloned(),
                    gpu: installed.gpu,
                    coral: installed.coral.then_some(true),
                    lan_address: installed.lan_address.clone(),
                    storage: installed
                        .storage
                        .iter()
                        .map(|(k, path)| {
                            (
                                k.clone(),
                                installed
                                    .shares
                                    .get(k)
                                    .cloned()
                                    .unwrap_or_else(|| path.clone()),
                            )
                        })
                        .collect(),
                    update: newer.map(|e| e.version.clone()),
                    needs_newer_server: catalogue
                        .newer
                        .iter()
                        .any(|a| a.id == installed.id)
                        .then_some(true),
                    withdrawn: (problem.is_none() && !catalogue.lists(&installed.id))
                        .then_some(true),
                    update_expansions: newer
                        .map(|e| app.permissions().expansions(&e.permissions))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|x| enzimos_server_protocol::AppExpansion {
                            kind: x.kind,
                            value: x.value,
                        })
                        .collect(),
                    manual_migrations: newer.is_some_and(|e| e.manual_migrations),
                    update_by_hand: (newer.is_some() && installed.catalogue == 0).then_some(true),
                    update_policy: Some(installed.update_policy),
                    has_icon: entries
                        .iter()
                        .any(|e| e.id == installed.id && e.icon.is_some()),
                    advanced: {
                        let adv = installed.effective_advanced().redacted();
                        if adv.is_empty() {
                            None
                        } else {
                            serde_json::to_value(&adv).ok()
                        }
                    },
                }
            })
            .collect();
        let (default_pool, default_pool_away) = apps.app_pool_preference();
        let overview = AppsOverview {
            default_pool,
            default_pool_away,
            catalogue: entries
                .iter()
                .map(|e| CatalogueApp {
                    id: e.id.clone(),
                    name: e.name.clone(),
                    version: e.version.clone(),
                    summary: e.summary.clone(),
                    categories: e.categories.clone(),
                    license: e.license.clone(),
                    has_icon: e.icon.is_some(),
                    screenshots: Some(e.screenshots.len() as u32),
                    manual_migrations: e.manual_migrations,
                    local_copies: e.local_copies.then_some(true),
                    permissions: permissions_view(&e.permissions, None),
                })
                .collect(),
            unavailable_pool: Apps::docker_root().and_then(|root| {
                let pool = docker_home(&root)?;
                let check = std::process::Command::new(
                    "/usr/lib/enzimos-server/enzimos-server-docker-storage",
                )
                .output()
                .ok()?;
                (check.status.code() == Some(1)).then(|| pool.to_owned())
            }),
            catalogue_problem: problem,
            catalogue_checking,
            catalogue_old_days: client.old_days(catalogue::unix_now()),
            newer_apps: catalogue
                .newer
                .iter()
                .map(|a| NewerApp {
                    id: a.id.clone(),
                    name: a.name.clone(),
                })
                .collect(),
            smart_folders: smart_choices(&installed),
            installed,
            plain_web_ports: self.0.plain_web_ports(),
        };
        serde_json::to_value(overview).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `app-details`: `{id}`. What the install form needs.
pub struct DetailsQuery(pub Apps);

impl Query for DetailsQuery {
    fn name(&self) -> &'static str {
        "app-details"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let entry = self.0.entry(id);
        // An installed app's settings are those of its own template, whatever
        // the catalogue says now.
        let app = match self.0.read(id) {
            Some((installed, app)) => self.0.offered(&installed, app, entry.as_ref().ok()).1,
            None => block(self.0.client().app(entry.as_ref().map_err(Clone::clone)?))?.0,
        };
        let primary_image = app
            .web
            .as_ref()
            .and_then(|w| app.services.get(&w.service))
            .or_else(|| app.services.values().next())
            .map(|s| s.image.clone());
        let details = AppDetails {
            screenshots: entry.map_or(0, |e| e.screenshots.len() as u32),
            id: app.id.clone(),
            name: app.name.clone(),
            version: app.version.clone(),
            description: app.description.clone(),
            homepage: app.homepage.clone(),
            permissions: permissions_view(&app.permissions(), Some(&app)),
            web_port: app.web.as_ref().map(|w| w.port),
            gpu_available: gpu_available(),
            coral_available: Some(!detect_coral_devices().is_empty()),
            existing_data_pools: Some(
                self.0
                    .storage
                    .workloads()
                    .pools
                    .iter()
                    .filter(|p| {
                        let dataset = format!("{}/app-{}", p.name, app.id);
                        let path = format!("{POOL_ROOT}/{dataset}");
                        data::exists(&self.0, &dataset, &path).unwrap_or(false)
                    })
                    .map(|p| p.name.clone())
                    .collect(),
            ),
            default_image: primary_image,
            nvidia_available: Some(nvidia_available()),
            allowed_capabilities: Some(
                ALLOWED_CAPABILITIES
                    .iter()
                    .map(|s| (*s).to_owned())
                    .collect(),
            ),
            vpn_apps: Some(available_vpn_apps(&self.0)),
            external_mounts: Some(crate::storage::mounts::mounted_names(&self.0.storage)),
            template_mounts: Some(
                app.web
                    .as_ref()
                    .map(|w| w.service.as_str())
                    .or_else(|| app.services.keys().next().map(String::as_str))
                    .and_then(|n| app.services.get(n))
                    .map(|s| s.mounts.iter().map(|m| m.target.clone()).collect())
                    .unwrap_or_default(),
            ),
        };
        serde_json::to_value(details).map_err(|e| Refusal("internal", e.to_string()))
    }
}

/// `app-icon`: `{id}`. The icon's SVG text.
pub struct IconQuery(pub Apps);

impl Query for IconQuery {
    fn name(&self) -> &'static str {
        "app-icon"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let entry = self.0.entry(param_str(params, "id")?)?;
        let svg = block(self.0.client().icon(&entry))?;
        Ok(json!({ "svg": String::from_utf8_lossy(&svg) }))
    }
}

/// `app-screenshot`: `{id, index}`. The WebP image, base64-encoded.
pub struct ScreenshotQuery(pub Apps);

impl Query for ScreenshotQuery {
    fn name(&self) -> &'static str {
        "app-screenshot"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let entry = self.0.entry(param_str(params, "id")?)?;
        let index = params["index"]
            .as_u64()
            .ok_or_else(|| Refusal("request-invalid", "index".into()))?;
        let image = block(self.0.client().screenshot(&entry, index as usize))?;
        Ok(json!({ "webp": data_encoding::BASE64.encode(&image) }))
    }
}

/// Where apps reach the server's AI: the API's app endpoint on the host, through Docker's host
/// gateway. The endpoint answers apps' containers only.
pub const APP_AI_URL: &str = "http://host.docker.internal:8471/v1";

/// `app-ai-tokens`: the SHA-256 of each AI-using app's token, by app id, so
/// the API can tell apps apart without holding their tokens.
pub struct AiTokensQuery(pub Apps);

impl Query for AiTokensQuery {
    fn name(&self) -> &'static str {
        "app-ai-tokens"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        use sha2::Digest;
        let tokens: serde_json::Map<String, Value> = self
            .0
            .installed()
            .into_iter()
            .filter(|(_, app)| app.integrations.ai)
            .filter_map(|(installed, _)| {
                let token = installed.secrets.get(render::AI_TOKEN)?;
                let digest: String = sha2::Sha256::digest(token.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                Some((installed.id, Value::String(digest)))
            })
            .collect();
        Ok(Value::Object(tokens))
    }
}

/// What may be secret in the arguments a person typed: whole ones and their
/// values. A command line can also be a single argument.
fn secrets_in_arguments(args: &[&str]) -> Vec<String> {
    let names_secret = crate::diagnostics::names_secret;
    let bare = |word: &str| word.trim_matches(['"', '\'']).to_owned();
    let mut found = vec![];
    let mut named = false;
    for word in args.iter().flat_map(|arg| arg.split_whitespace()).map(bare) {
        let option = word.starts_with('-');
        if !option && (named || word.len() >= 8) {
            found.push(word.clone());
        }
        let parts = word.split_once('=');
        if let Some((name, value)) = parts
            && (names_secret(name) || value.len() >= 8)
        {
            found.push(bare(value));
        }
        named = option && parts.is_none() && names_secret(&word);
    }
    let whole = args
        .iter()
        .filter(|arg| arg.len() >= 8 && !arg.starts_with('-'));
    found.extend(whole.map(|arg| arg.to_string()));
    found
}

/// Compose gives the lines of one container after another's, each with its
/// time after the container's name.
fn by_time(log: &str) -> String {
    let mut last = "";
    let mut lines: Vec<(&str, &str)> = log
        .split_inclusive('\n')
        .map(|line| {
            let time = line
                .split_once("| ")
                .and_then(|(_, rest)| rest.split(' ').next());
            last = time.filter(|time| time.starts_with("20")).unwrap_or(last);
            (last, line)
        })
        .collect();
    lines.sort_by_key(|(time, _)| *time);
    lines.into_iter().map(|(_, line)| line).collect()
}

/// Takes out of an app's log what the server knows to be secret there, then what looks like it.
fn without_secrets(installed: &Installed, log: &str) -> String {
    let advanced = installed.effective_advanced();
    let args = advanced
        .command
        .iter()
        .flatten()
        .chain(&advanced.extra_args);
    let args: Vec<&str> = args.map(String::as_str).collect();
    let typed = secrets_in_arguments(&args);
    let env = &advanced.env;
    // Short values, such as "true" or a port, would be taken out everywhere.
    let known = env
        .iter()
        .filter(|(name, value)| value.len() >= 8 || crate::diagnostics::names_secret(name))
        .map(|(_, value)| value.as_str())
        .chain(installed.secrets.values().map(String::as_str))
        .chain(typed.iter().map(String::as_str));
    let mut parts: Vec<String> = known
        .flat_map(|value| {
            let quoted = json!(value).to_string();
            let escaped = quoted[1..quoted.len() - 1].to_owned();
            value
                .lines()
                .map(str::to_owned)
                .chain([escaped])
                .collect::<Vec<_>>()
        })
        .filter(|part| part.trim().len() >= 4)
        .collect();
    parts.sort_by_key(|part| std::cmp::Reverse(part.len()));
    let mut log = crate::diagnostics::without_controls(log);
    for part in &parts {
        log = log.replace(part, "[REDACTED]");
    }
    crate::diagnostics::redact_secrets(&log)
}

pub struct FirstLogin(pub Apps);

impl Query for FirstLogin {
    fn name(&self) -> &'static str {
        "app-first-login"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let missing = || Refusal("not-found", "First password unavailable".into());
        if is_installing(id) {
            return Err(missing());
        }
        let (installed, _) = self.0.read(id).ok_or_else(missing)?;
        let password = installed.first_password().ok_or_else(missing)?;
        Ok(json!({ "password": password }))
    }
}

/// `app-logs`: `{id, lines, clean}`. A `clean` log is for AI agents.
pub struct LogsQuery(pub Apps);

impl Query for LogsQuery {
    fn name(&self) -> &'static str {
        "app-logs"
    }

    fn run(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let lines = params["lines"]
            .as_u64()
            .unwrap_or(200)
            .clamp(1, 2000)
            .to_string();
        let clean = params["clean"] == true;
        let Some((installed, _)) = self.0.read(id) else {
            if clean {
                return Err(Refusal("not-found", format!("{id} is not installed")));
            }
            return containers::logs(&self.0, id, &lines);
        };
        let out = runtime::compose(
            id,
            &self.0.compose_file(id),
            &["logs", "--no-color", "--timestamps", "--tail", &lines],
        )?;
        let out = if clean {
            without_secrets(&installed, &by_time(&out))
        } else {
            without_secrets(&installed, &out)
        };
        Ok(json!({ "logs": out }))
    }
}

struct Placement {
    storage: BTreeMap<String, String>,
    shares: BTreeMap<String, String>,
    data_path: String,
    dataset: String,
}

fn place(
    apps: &Apps,
    app: &App,
    pool: &str,
    choices: &BTreeMap<String, String>,
    create_shares: &[String],
) -> Result<Placement, Refusal> {
    let durable = apps.storage.workloads();
    let runtime = apps.storage.runtime();
    let managed = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    let dataset = format!("{}/app-{}", managed.name, app.id);
    let data_path = format!("{POOL_ROOT}/{dataset}");
    let mut storage = BTreeMap::new();
    let mut shares = BTreeMap::new();
    for (key, declared) in &app.storage {
        match declared.kind {
            StorageKind::Data => {
                storage.insert(key.clone(), format!("{data_path}/{key}"));
            }
            StorageKind::Share => {
                let name = choices.get(key).ok_or_else(|| {
                    Refusal(
                        "request-invalid",
                        format!("choose a share for {}", declared.label),
                    )
                })?;
                if let Some(folder) = app_folders::chosen(name) {
                    let edit = declared.access == Access::Rw;
                    app_folders::check(folder, edit)?;
                    storage.insert(key.clone(), app_folders::path(&app.id, folder, edit));
                    shares.insert(key.clone(), name.clone());
                    continue;
                }
                let durable_share = durable.shares.iter().find(|s| &s.name == name);
                let imported = runtime
                    .imports
                    .iter()
                    .flat_map(|i| &i.shares)
                    .find(|s| &s.name == name);
                let (path, read_only) = match (durable_share, imported) {
                    (Some(s), _) => (s.path.clone(), s.read_only),
                    (None, Some(s)) => (s.path.clone(), true),
                    (None, None) if create_shares.iter().any(|c| c == name) => {
                        (format!("{POOL_ROOT}/{pool}/{name}"), false)
                    }
                    _ => return Err(Refusal("not-found", format!("no share named {name}"))),
                };
                if read_only && declared.access == Access::Rw {
                    return Err(Refusal(
                        "read-only",
                        format!("{name} is read-only, and {} needs to write", app.name),
                    ));
                }
                storage.insert(key.clone(), path);
                shares.insert(key.clone(), name.clone());
            }
        }
    }
    Ok(Placement {
        storage,
        shares,
        data_path,
        dataset,
    })
}

fn smart_folders(app: &App, installed: &Installed) -> Vec<app_folders::Want> {
    let effective = installed
        .advanced
        .uid
        .or_else(|| ids(APPS_USER, false))
        .unwrap_or(0);
    let mut wants: Vec<_> = installed
        .shares
        .iter()
        .filter_map(|(key, choice)| {
            let folder = app_folders::chosen(choice)?.to_owned();
            let service = app
                .services
                .values()
                .find(|s| s.mounts.iter().any(|m| m.storage == *key))?;
            let told = service
                .user
                .iter()
                .chain(service.environment.values())
                .any(|v| v.contains("{{uid}}"));
            Some(app_folders::Want {
                folder,
                edit: app.storage.get(key)?.access == Access::Rw,
                uid: match app.id.as_str() {
                    _ if told => effective,
                    "nextcloud" => 33,
                    _ => 0,
                },
            })
        })
        .collect();
    wants.dedup();
    wants
}

fn choice_name(choice: &str) -> String {
    let Some(id) = app_folders::chosen(choice) else {
        return choice.to_owned();
    };
    app_folders::choices()
        .into_iter()
        .find(|c| c.value == choice)
        .map(|c| c.name)
        .or_else(|| app_folders::last_name(id))
        .unwrap_or_else(|| choice.to_owned())
}

fn person_for(access: Access, choice: Option<&String>) -> Option<String> {
    app_folders::choices()
        .into_iter()
        .find(|c| access == Access::Rw && Some(&c.value) == choice)?
        .person
}

fn smart_choices(installed: &[InstalledApp]) -> Vec<AppFolder> {
    let mut all: Vec<_> = app_folders::choices()
        .into_iter()
        .map(|c| AppFolder {
            value: c.value,
            name: c.name,
            pool: Some(c.pool),
            person: c.person,
        })
        .collect();
    for (_, choice) in installed.iter().flat_map(|app| &app.storage) {
        if let Some(name) = app_folders::chosen(choice).and_then(app_folders::last_name)
            && !all.iter().any(|f| f.value == *choice)
        {
            all.push(AppFolder {
                value: choice.clone(),
                name,
                pool: None,
                person: None,
            });
        }
    }
    all
}

fn taken_ports(apps: &Apps, except: &str) -> Vec<u16> {
    let mut taken = listening();
    if let Some((own, _)) = apps.read(except) {
        taken.retain(|port| {
            own.web_port != Some(*port) && own.advanced.ports.iter().all(|p| p.host_port != *port)
        });
    }
    for (installed, app) in apps.installed() {
        if installed.id != except {
            taken.extend(installed.web_port);
            taken.extend(app.network.lan_ports.iter().map(|p| p.port));
            taken.extend(installed.advanced.ports.iter().map(|p| p.host_port));
        }
    }
    taken
}

/// `app-install`: `{id, pool, storage: {key: share}, gpu}`.
pub struct AppInstall(pub Apps);

// Catalogue descriptions can change without changing the app or its review.
fn install_digest(app: &App) -> String {
    let mut definition = json!(app);
    for field in [
        "summary",
        "description",
        "categories",
        "license",
        "homepage",
    ] {
        definition.as_object_mut().unwrap().remove(field);
    }
    crate::operation::plan_digest(&definition)
}

fn check_install_definition(plan: &Value, app: &App, sha256: &str) -> Result<(), Refusal> {
    let same = match plan.get("installDigest") {
        Some(reviewed) => *reviewed == install_digest(app),
        None => plan["sha256"] == sha256,
    };
    if !same {
        return Err(Refusal(
            "plan-stale",
            "The app changed. Review the installation again.".into(),
        ));
    }
    Ok(())
}

impl Provider for AppInstall {
    fn name(&self) -> &'static str {
        "app-install"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let apps = &self.0;
        let id = param_str(params, "id")?;
        if apps.read(id).is_some() {
            return Err(Refusal("already-installed", format!("{id} is installed")));
        }
        let entry = apps.entry(id)?;
        let (app, _) = block(apps.client().app(&entry))?;
        let problems = policy::check(&app);
        if !problems.is_empty() {
            return Err(Refusal("policy", problems.join("; ")));
        }
        let pool = param_str(params, "pool")?;
        if apps
            .storage
            .workloads()
            .pools
            .iter()
            .any(|p| p.name == pool && p.kind == PoolKind::Array)
        {
            return Err(array_refusal());
        }
        let choices: BTreeMap<String, String> =
            serde_json::from_value(params["storage"].clone()).unwrap_or_default();
        let create_shares = parse_create_shares(params)?;
        validate_create_shares(apps, pool, &create_shares)?;
        let placement = place(apps, &app, pool, &choices, &create_shares)?;
        let want_gpu = params["gpu"] == true;
        let gpu = match app.devices.gpu {
            GpuUse::None => false,
            GpuUse::Optional => want_gpu && gpu_available(),
            GpuUse::Required if gpu_available() => true,
            GpuUse::Required => {
                return Err(Refusal(
                    "no-gpu",
                    format!(
                        "{} needs a GPU, and this server has none it can use",
                        app.name
                    ),
                ));
            }
        };
        let want_coral = params["coral"] == true;
        let coral_present = !detect_coral_devices().is_empty();
        let coral = match app.devices.coral {
            GpuUse::None => false,
            GpuUse::Optional => want_coral && coral_present,
            GpuUse::Required if coral_present => true,
            GpuUse::Required => {
                return Err(Refusal(
                    "no-coral",
                    format!(
                        "{} needs a Coral TPU, and this server has none attached",
                        app.name
                    ),
                ));
            }
        };
        let other_lan_ips = other_catalogue_lan_ips(apps, id);
        let lan_address = params["lanAddress"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let lan_network = match (&app.network.macvlan, &lan_address) {
            (Some(mv), Some(addr)) => {
                let (net, _ip) =
                    custom::ensure_catalogue_lan(id, &mv.service, addr, &other_lan_ips, false)?;
                Some(net)
            }
            (None, Some(_)) => {
                return Err(Refusal(
                    "request-invalid",
                    format!("{} does not support a dedicated LAN address", app.name),
                ));
            }
            _ => None,
        };
        let mut taken = taken_ports(apps, id);
        for port in &app.network.lan_ports {
            if taken.contains(&port.port) || RESERVED_PORTS.contains(&port.port) {
                return Err(Refusal(
                    "port-taken",
                    format!("port {} is in use", port.port),
                ));
            }
        }
        let on_host = |service: &str| {
            app.network
                .host
                .as_ref()
                .is_some_and(|h| h.service == service)
        };
        let mut advanced = parse_advanced(params)?;
        let vpn_apps = available_vpn_apps(apps);
        policy::check_advanced_config(&app, &advanced, &taken, MAX_APP_MEMORY_MB, &vpn_apps)
            .map_err(|msg| Refusal("policy", msg))?;
        pin_image(&mut advanced, custom::image_digest)?;
        let _extra_mounts = resolve_extra_mounts(
            apps,
            &advanced.extra_mounts,
            &create_shares,
            Some(pool),
            false,
        )?;
        if advanced.network_mode == Some(NetworkModeOverride::VpnContainer)
            && let Some(vpn_app) = &advanced.vpn_app
        {
            let _ = resolve_vpn_container(apps, vpn_app)?;
        }
        let requested_port = advanced.web_port;
        let env_keys: Vec<String> = advanced.env.keys().cloned().collect();
        let env_token = stage_env_secrets(apps, &advanced.env)?;
        let redacted_advanced = advanced.redacted();
        let memory_mb = advanced.memory_mb;

        taken.extend(app.network.lan_ports.iter().map(|p| p.port));
        let web_port = if advanced.network_mode == Some(NetworkModeOverride::VpnContainer) {
            None
        } else {
            match &app.web {
                // On the host network the app's own port is the only one it has.
                Some(web)
                    if on_host(&web.service)
                        && advanced.network_mode != Some(NetworkModeOverride::Bridge) =>
                {
                    if taken.contains(&web.port) || RESERVED_PORTS.contains(&web.port) {
                        return Err(Refusal(
                            "port-taken",
                            format!("port {} is in use", web.port),
                        ));
                    }
                    Some(web.port)
                }
                Some(web) => Some(requested_port.unwrap_or_else(|| choose_port(web.port, &taken))),
                None => None,
            }
        };
        let existing = data::exists(apps, &placement.dataset, &placement.data_path)?;
        Ok(json!({
            "id": app.id,
            "name": app.name,
            "version": app.version,
            "sha256": entry.template.sha256,
            "installDigest": install_digest(&app),
            "pool": pool,
            "dataset": placement.dataset,
            "path": placement.data_path,
            "storage": app.storage.iter().map(|(k, s)| json!({
                "key": k, "label": s.label,
                "kind": if s.kind == StorageKind::Share { "share" } else { "data" },
                "access": if s.access == Access::Rw { "rw" } else { "ro" },
                "share": placement.shares.get(k).map(|c| choice_name(c)),
                "person": person_for(s.access, placement.shares.get(k)),
                "hostPath": placement.storage.get(k),
            })).collect::<Vec<_>>(),
            "choices": choices,
            "createShares": create_shares,
            "gpu": gpu,
            "coral": coral,
            "lanAddress": lan_address,
            "lanNetwork": lan_network,
            "webPort": web_port,
            "envKeys": env_keys,
            "envToken": env_token,
            "memoryMb": memory_mb,
            "advanced": if redacted_advanced.is_empty() { Value::Null } else { serde_json::to_value(&redacted_advanced).unwrap_or(Value::Null) },
            "webUrl": web_url(&app, web_port),
            "lanPorts": permissions_view(&app.permissions(), Some(&app)).lan_ports,
            "images": app.services.values().map(|s| s.image.clone()).collect::<Vec<_>>(),
            "capabilities": app.permissions().capabilities,
            "hostNetwork": app.network.host.as_ref().map(|h| &h.reason),
            "vpnTunnel": app.network.vpn_tunnel.as_ref().map(|v| &v.reason),
            "ai": app.integrations.ai,
            "existingData": if existing {
                json!(parse_existing_data_mode(params))
            } else {
                Value::Null
            },
            "stepIds": install_step_ids(
                existing,
                parse_existing_data_mode(params),
            ),
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || install(&apps, &plan, &progress))
                .await
                .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn parse_existing_data_mode(params: &Value) -> &'static str {
    match params["existingData"].as_str() {
        Some("fresh") => "fresh",
        _ => "reuse",
    }
}

fn install_step_ids(has_existing: bool, mode: &str) -> Vec<&'static str> {
    if !has_existing {
        vec!["app-dataset", "app-pull", "app-start", "app-health"]
    } else if mode == "fresh" {
        vec![
            "app-reset-data",
            "app-dataset",
            "app-pull",
            "app-start",
            "app-health",
        ]
    } else {
        vec!["app-reuse-data", "app-pull", "app-start", "app-health"]
    }
}

fn create_dataset(apps: &Apps, pool: &str, dataset: &str, path: &str) -> Result<(), Refusal> {
    create_volume(apps, pool, dataset, path)?;
    adopt_dataset(apps, pool, dataset)
}

fn create_volume(apps: &Apps, pool: &str, dataset: &str, path: &str) -> Result<(), Refusal> {
    boundary::check_allocation(&apps.storage, Path::new(path))?;
    let durable = apps.storage.workloads();
    let kind = durable
        .pools
        .iter()
        .find(|p| p.name == pool)
        .map(|p| p.kind)
        .ok_or_else(|| Refusal("pool-not-found", pool.into()))?;
    if Path::new(path).exists() {
        return Err(Refusal("name-taken", format!("{dataset} exists")));
    }
    apps.storage.require_open(pool)?;
    match kind {
        PoolKind::Zfs => {
            run("command-failed", "zfs", &["create", dataset])?;
        }
        PoolKind::Btrfs => {
            run("command-failed", "btrfs", &["subvolume", "create", path])?;
            crate::storage::settle(None, Path::new(path))?;
        }
        PoolKind::Array => return Err(array_refusal()),
    }
    Ok(())
}

fn adopt_dataset(apps: &Apps, pool: &str, dataset: &str) -> Result<(), Refusal> {
    apps.storage.update_durable(|s| {
        if let Some(p) = s.pools.iter_mut().find(|p| p.name == pool)
            && !p.datasets.iter().any(|d| d == dataset)
        {
            p.datasets.push(dataset.to_owned());
        }
        Ok(())
    })
}

fn is_smart(installed: &Installed, key: &str) -> bool {
    installed
        .shares
        .get(key)
        .is_some_and(|choice| app_folders::chosen(choice).is_some())
}

fn prepare_folders(app: &App, installed: &Installed, uid: u32, gid: u32) -> Result<(), Refusal> {
    let mut folders = vec![installed.data_path.clone()];
    for service in app.services.values() {
        for mount in &service.mounts {
            let Some(base) = installed.storage.get(&mount.storage) else {
                continue;
            };
            let declared = &app.storage[&mount.storage];
            if is_smart(installed, &mount.storage) {
                continue;
            }
            if declared.kind == StorageKind::Data {
                folders.push(base.clone());
            }
            if !mount.path.is_empty()
                && !(declared.kind == StorageKind::Share && declared.access == Access::Ro)
            {
                folders.push(format!("{base}/{}", mount.path));
            }
        }
    }
    // The data folder and the shares can hold anything their users put there, links included:
    // every folder is made and given its owner through handles that never follow one.
    let fail =
        |folder: &str, e: std::io::Error| Refusal("command-failed", format!("{folder}: {e}"));
    let data = Path::new(&installed.data_path);
    for folder in folders {
        if let Ok(rel) = Path::new(&folder).strip_prefix(data) {
            let base = crate::safe_fs::open_dir(data).map_err(|e| fail(&folder, e))?;
            let fd =
                crate::safe_fs::ensure_dirs(&base, rel, 0o2770).map_err(|e| fail(&folder, e))?;
            crate::safe_fs::own(&fd, uid, gid, 0o2770).map_err(|e| fail(&folder, e))?;
        } else {
            let share = installed
                .storage
                .values()
                .map(Path::new)
                .find(|base| Path::new(&folder).starts_with(base))
                .ok_or_else(|| fail(&folder, std::io::ErrorKind::InvalidInput.into()))?;
            let rel = Path::new(&folder)
                .strip_prefix(share)
                .unwrap_or(Path::new("."));
            let base = crate::safe_fs::open_dir(share).map_err(|e| fail(&folder, e))?;
            crate::safe_fs::ensure_dirs(&base, rel, 0o2770).map_err(|e| fail(&folder, e))?;
        }
    }
    if app.id == "nextcloud" {
        // The nested share makes Docker create data as root before Nextcloud
        // can give the empty directory to its web server.
        let base = crate::safe_fs::open_dir(data).map_err(|e| fail(&installed.data_path, e))?;
        for path in ["data/html", "data/html/data"] {
            let dir = crate::safe_fs::ensure_dirs(&base, Path::new(path), 0o2770)
                .map_err(|e| fail(path, e))?;
            crate::safe_fs::own(&dir, 33, 33, 0o2770).map_err(|e| fail(path, e))?;
        }
    }
    Ok(())
}

/// Detects Coral PCIe/M.2 (`/dev/apex_*`) and Google Coral USB devices
/// (`1a6e:089a` / `18d1:9302` -> `/dev/bus/usb/BBB/DDD`) if present.
fn detect_coral_devices() -> Vec<String> {
    detect_coral_in(Path::new("/dev"), Path::new("/sys/bus/usb/devices"))
}

fn detect_coral_in(dev_root: &Path, usb_sys_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..4 {
        let p = dev_root.join(format!("apex_{i}"));
        if p.exists() {
            out.push(format!("/dev/apex_{i}"));
        }
    }
    if let Ok(entries) = std::fs::read_dir(usb_sys_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let vendor = std::fs::read_to_string(path.join("idVendor"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            let product = std::fs::read_to_string(path.join("idProduct"))
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase();
            if matches!(
                (vendor.as_str(), product.as_str()),
                ("1a6e", "089a") | ("18d1", "9302")
            ) && let (Ok(bus), Ok(dev)) = (
                std::fs::read_to_string(path.join("busnum"))
                    .unwrap_or_default()
                    .trim()
                    .parse::<u32>(),
                std::fs::read_to_string(path.join("devnum"))
                    .unwrap_or_default()
                    .trim()
                    .parse::<u32>(),
            ) {
                let rel = format!("bus/usb/{bus:03}/{dev:03}");
                if dev_root.join(&rel).exists() {
                    out.push(format!("/dev/{rel}"));
                }
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn other_catalogue_lan_ips(apps: &Apps, except: &str) -> Vec<String> {
    apps.installed()
        .into_iter()
        .filter(|(inst, _)| inst.id != except)
        .filter_map(|(inst, _)| inst.lan_address)
        .collect()
}

fn resolve_optional_hardware(mode: GpuUse, requested: bool, available: bool) -> bool {
    match mode {
        GpuUse::None => false,
        GpuUse::Optional => requested && available,
        GpuUse::Required => available,
    }
}

fn render_for(apps: &Apps, app: &App, installed: &Installed) -> Result<Value, Refusal> {
    let default_uid = ids(APPS_USER, false)
        .ok_or_else(|| Refusal("internal", format!("no {APPS_USER} account")))?;
    let default_gid = ids(SHARE_GROUP, true)
        .ok_or_else(|| Refusal("internal", format!("no {SHARE_GROUP} group")))?;
    let advanced = installed.effective_advanced();
    let uid = advanced.uid.unwrap_or(default_uid);
    let gid = advanced.gid.unwrap_or(default_gid);
    let extra_mounts = resolve_extra_mounts(apps, &advanced.extra_mounts, &[], None, true)?;
    let vpn_container = if advanced.network_mode == Some(NetworkModeOverride::VpnContainer)
        && let Some(vpn_app) = &advanced.vpn_app
    {
        Some(resolve_vpn_container(apps, vpn_app)?)
    } else {
        None
    };
    let install = Install {
        project: runtime::project(&installed.id),
        time_zone: crate::timezone::name(),
        web_url: web_url(app, installed.web_port).unwrap_or_default(),
        uid,
        gid,
        storage: installed.storage.clone(),
        secrets: installed.secrets.clone(),
        gpu: if installed.gpu {
            ids("render", true)
        } else {
            None
        },
        coral: if app.devices.coral != GpuUse::None && installed.coral {
            detect_coral_devices()
        } else {
            Vec::new()
        },
        lan: match (&installed.lan_network, &installed.lan_address) {
            (Some(network), Some(address)) if app.network.macvlan.is_some() => {
                Some(enzimos_server_apps::render::LanAttachment {
                    network: network.clone(),
                    address: address.clone(),
                })
            }
            _ => None,
        },
        web_port: installed.web_port,
        web_loopback: !apps.plain_web_ports(),
        ai_url: if app.integrations.ai {
            APP_AI_URL.to_owned()
        } else {
            String::new()
        },
        ai_token: if app.integrations.ai {
            installed
                .secrets
                .get(render::AI_TOKEN)
                .cloned()
                .unwrap_or_default()
        } else {
            String::new()
        },
        env_overrides: installed.env_overrides.clone(),
        memory_mb: installed.memory_mb,
        extra_mounts: extra_mounts.clone(),
        vpn_container: vpn_container.clone(),
        advanced: advanced.clone(),
    };
    let compose = render(app, &install).map_err(|e| Refusal("policy", e))?;
    let allowed: Vec<String> = installed
        .storage
        .values()
        .cloned()
        .chain([installed.data_path.clone()])
        .chain(extra_mounts.iter().map(|m| m.host_path.clone()))
        .collect();
    let problems = policy::check_rendered_with_overrides(
        app,
        &compose,
        &allowed,
        &advanced,
        vpn_container.as_deref(),
    );
    if !problems.is_empty() {
        return Err(Refusal("policy", problems.join("; ")));
    }
    Ok(compose)
}

static INSTALLING_APPS: std::sync::LazyLock<std::sync::Mutex<std::collections::BTreeSet<String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::BTreeSet::new()));

struct InstallGuard(String);

impl InstallGuard {
    fn new(id: &str) -> Self {
        if let Ok(mut set) = INSTALLING_APPS.lock() {
            set.insert(id.to_owned());
        }
        Self(id.to_owned())
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = INSTALLING_APPS.lock() {
            set.remove(&self.0);
        }
    }
}

fn is_installing(id: &str) -> bool {
    INSTALLING_APPS
        .lock()
        .map(|set| set.contains(id))
        .unwrap_or(false)
}

fn install(apps: &Apps, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "id")?.to_owned();
    let _installing = InstallGuard::new(&id);
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(Refusal("plan-invalid", id));
    }
    progress("checking");
    let entry = apps.entry(&id)?;
    let (app, template) = block(apps.client().app(&entry))?;
    if let Err(error) = check_install_definition(plan, &app, &entry.template.sha256) {
        discard_staged_env(apps, plan);
        return Err(error);
    }
    let pool = param_str(plan, "pool")?;
    let choices: BTreeMap<String, String> =
        serde_json::from_value(plan["choices"].clone()).unwrap_or_default();
    let existing_mode = plan["existingData"].as_str();
    if let Some(dataset) = existing_mode.and(plan["dataset"].as_str())
        && let Err(e) = data::open(apps, dataset, &format!("{POOL_ROOT}/{dataset}"))
    {
        discard_staged_env(apps, plan);
        return Err(e);
    }
    let create_shares = parse_create_shares(plan)?;
    for share_name in &create_shares {
        ensure_media_share(apps, pool, share_name)?;
    }
    let placement = place(apps, &app, pool, &choices, &[])?;
    if Some(placement.dataset.as_str()) != plan["dataset"].as_str() {
        discard_staged_env(apps, plan);
        return Err(Refusal(
            "plan-stale",
            "the storage changed since the review".into(),
        ));
    }
    let reused_existing = existing_mode == Some("reuse");
    let record = if existing_mode.is_some() {
        Some(apps.kept_record(&placement.dataset, &placement.data_path)?)
    } else {
        None
    };
    let mut saved = BTreeMap::new();
    let mut backup_id = Some(random_secret()?);
    if reused_existing && let Some(path) = &record {
        match std::fs::read(path) {
            Ok(bytes) => {
                let old: Installed = serde_json::from_slice(&bytes)
                    .map_err(|e| Refusal("state-unreadable", e.to_string()))?;
                if old.id == id
                    && old.dataset == placement.dataset
                    && old.data_path == placement.data_path
                {
                    saved = old.secrets;
                    saved.remove(render::AI_TOKEN);
                    backup_id = old.backup_id;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(Refusal("state-unreadable", e.to_string())),
        }
    }
    let mut secrets = BTreeMap::new();
    for name in render::secret_names(&app) {
        let value = match saved.remove(&name) {
            Some(value) => value,
            None => random_secret()?,
        };
        secrets.insert(name, value);
    }
    let other_lan_ips = other_catalogue_lan_ips(apps, &id);
    let lan_address = plan["lanAddress"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let lan_network = match (&app.network.macvlan, &lan_address) {
        (Some(mv), Some(addr)) => {
            docker_storage(apps, pool)?;
            runtime::ensure_docker()?;
            let (net, _ip) =
                custom::ensure_catalogue_lan(&id, &mv.service, addr, &other_lan_ips, true)?;
            Some(net)
        }
        _ => None,
    };
    let mut advanced = parse_advanced(plan)?;
    let staged_env = take_staged_env(apps, plan)?;
    if !staged_env.is_empty() {
        advanced.env = staged_env;
    }
    let installed = Installed {
        id: id.clone(),
        name: app.name.clone(),
        version: app.version.clone(),
        sha256: entry.template.sha256.clone(),
        catalogue: entry.sequence,
        pool: pool.to_owned(),
        dataset: placement.dataset.clone(),
        data_path: placement.data_path.clone(),
        storage: placement.storage,
        shares: placement.shares,
        gpu: plan["gpu"] == true,
        coral: plan["coral"] == true,
        lan_address,
        lan_network,
        web_port: plan["webPort"].as_u64().and_then(|p| u16::try_from(p).ok()),
        secrets,
        password_added: false,
        env_overrides: advanced.env.clone(),
        memory_mb: advanced.memory_mb,
        update_policy: AppUpdatePolicy::default(),
        advanced,
        backup_id,
    };
    if reused_existing {
        progress("app-reuse-data");
        let _ = adopt_dataset(apps, pool, &installed.dataset);
    } else {
        if existing_mode == Some("fresh") {
            progress("app-reset-data");
            remove_dataset(apps, pool, &installed.dataset, &installed.data_path);
        }
        progress("app-dataset");
        create_dataset(apps, pool, &installed.dataset, &installed.data_path)?;
    }
    let undo = |apps: &Apps, installed: &Installed| {
        let file = apps.compose_file(&installed.id);
        runtime::cleanup_project(&installed.id, &file);
        let _ = std::fs::remove_dir_all(apps.dir(&installed.id));
        if !reused_existing {
            remove_dataset(
                apps,
                &installed.pool,
                &installed.dataset,
                &installed.data_path,
            );
        }
    };
    let outcome = (|| {
        let uid = ids(APPS_USER, false)
            .ok_or_else(|| Refusal("internal", format!("no {APPS_USER} account")))?;
        let gid = ids(SHARE_GROUP, true)
            .ok_or_else(|| Refusal("internal", format!("no {SHARE_GROUP} group")))?;
        let eff_uid = installed.advanced.uid.unwrap_or(uid);
        let eff_gid = installed.advanced.gid.unwrap_or(gid);
        prepare_folders(&app, &installed, eff_uid, eff_gid)?;
        for (key, declared) in &app.storage {
            if declared.kind == StorageKind::Share
                && declared.access == Access::Rw
                && !is_smart(&installed, key)
                && let Some(path) = installed.storage.get(key)
            {
                let _ = prepare_shared_permissions(Path::new(path), gid);
            }
        }
        let compose = render_for(apps, &app, &installed)?;
        apps.save(&installed, &template, &compose)?;
        docker_storage(apps, pool)?;
        runtime::ensure_docker()?;
        progress("app-pull");
        runtime::pull(&id, &apps.compose_file(&id), progress)?;
        progress("app-start");
        runtime::compose(
            &id,
            &apps.compose_file(&id),
            &["up", "--detach", "--remove-orphans"],
        )?;
        progress("app-health");
        let services: Vec<String> = app.services.keys().cloned().collect();
        runtime::wait_healthy(
            &id,
            &apps.compose_file(&id),
            &services,
            Duration::from_secs(u64::from(app.health.timeout_seconds)),
        )
    })();
    if let Err(e) = outcome {
        undo(apps, &installed);
        return Err(Refusal(e.0, without_secrets(&installed, &e.1)));
    }
    if let Some(path) = record {
        let _ = std::fs::remove_file(path);
    }
    sync_firewall(apps);
    Ok(
        json!({ "installed": id, "version": app.version, "webUrl": web_url(&app, installed.web_port) }),
    )
}

fn check_restored_overrides(
    app: &App,
    backed: &Installed,
    vpn_apps: &[String],
) -> Result<(), Refusal> {
    policy::check_advanced_config(
        app,
        &backed.effective_advanced(),
        &[],
        MAX_APP_MEMORY_MB,
        vpn_apps,
    )
    .map_err(|msg| Refusal("backup-invalid", msg))
}

/// A template to set an app up from, checked like a new install's.
pub(crate) struct Definition {
    app: App,
    template: Vec<u8>,
    sha256: String,
    catalogue: u64,
}

impl Definition {
    fn checked(id: &str, template: &[u8], sha256: &str, catalogue: u64) -> Result<Self, String> {
        let (app, entry) = enzimos_server_apps::catalogue::entry(template, None, Vec::new())?;
        if app.id != id || entry.template.sha256 != sha256 {
            return Err(format!("not the template of {id}"));
        }
        Ok(Self {
            app,
            template: template.to_vec(),
            sha256: entry.template.sha256,
            catalogue,
        })
    }

    fn offered(apps: &Apps, backed: &Installed) -> Result<Self, Refusal> {
        let mut entry = apps.entry(&backed.id);
        if !entry.as_ref().is_ok_and(|e| !backed.ahead_of(e)) {
            // The app's data may be newer than the catalogue at hand.
            if let Err(e) = block(apps.client().check()) {
                tracing::warn!(error = %e.1, "the online app catalogue was not updated");
            }
            entry = apps.entry(&backed.id);
        }
        let entry = entry?;
        if backed.ahead_of(&entry) {
            return Err(Refusal(
                "app-catalogue-older",
                format!(
                    "{} {} is newer than {}",
                    backed.name, backed.version, entry.version
                ),
            ));
        }
        let (app, template) = block(apps.client().app(&entry))?;
        Ok(Self {
            app,
            template,
            sha256: entry.template.sha256,
            catalogue: entry.sequence,
        })
    }

    /// The backup's own template, only for an app the catalogue dropped.
    fn withdrawn(backed: &Installed, saved: &Value, held: &Catalogue) -> Result<Self, Refusal> {
        if held.lists(&backed.id) {
            return Err(Refusal(
                "catalogue-unavailable",
                format!("the template of {} is missing", backed.name),
            ));
        }
        if backed.catalogue > held.sequence {
            return Err(Refusal(
                "app-catalogue-older",
                format!("the catalogue is older than {}", backed.name),
            ));
        }
        let template = saved["template"].as_str().ok_or_else(|| {
            Refusal(
                "app-withdrawn",
                format!("the backup has no template of {}", backed.name),
            )
        })?;
        let sha256 = saved["installed"]["sha256"].as_str().unwrap_or_default();
        Self::checked(&backed.id, template.as_bytes(), sha256, backed.catalogue).map_err(|e| {
            Refusal(
                "policy",
                format!("The app definition in this backup can't be used on this server: {e}"),
            )
        })
    }

    /// What a data backup of an app is set up from: the installed version, so that a restore
    /// never updates an app by the way, unless the backup is newer; then the catalogue's.
    pub(crate) fn for_backup(
        apps: &Apps,
        backed: &Installed,
        saved: &Value,
    ) -> Result<Self, Refusal> {
        let id = &backed.id;
        if let Some((now, _)) = apps.read(id)
            && !backed.newer_than(&now.version, now.catalogue)
            && let Ok(template) = std::fs::read(apps.dir(id).join("app.toml"))
            && let Ok(found) = Self::checked(id, &template, &now.sha256, now.catalogue)
        {
            return Ok(found);
        }
        match Self::offered(apps, backed) {
            Err(e) if e.0 == "not-found" => Self::withdrawn(backed, saved, &apps.client().held()?),
            found => found,
        }
    }
}

/// Installs an app again from a settings backup: only the choices, overrides and secrets come
/// from the backup. The template is the catalogue's own, checked against the policy and rendered
/// here like a new install; the app's data must already be on a restored pool. On failure the
/// definitions go and the data stays.
pub fn reinstall(apps: &Apps, backed: &Installed) -> Result<Value, Refusal> {
    let id = backed.id.clone();
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(Refusal("backup-invalid", "not an app id".into()));
    }
    // Definitions from an earlier try (they are saved before the images
    // are pulled) or from an install since: done only if the app runs.
    if let Some((_, app)) = apps.read(&id) {
        let services: Vec<String> = app.services.keys().cloned().collect();
        if runtime::status(&id, &apps.compose_file(&id), &services) == runtime::Status::Running {
            return Ok(json!({ "installed": id, "already": true }));
        }
    }
    set_up_again(apps, backed, Definition::offered(apps, backed)?)
}

fn set_up_again(apps: &Apps, backed: &Installed, definition: Definition) -> Result<Value, Refusal> {
    let id = backed.id.clone();
    let Definition {
        app,
        template,
        sha256,
        catalogue,
    } = definition;
    let problems = policy::check(&app);
    if !problems.is_empty() {
        return Err(Refusal("policy", problems.join("; ")));
    }
    check_restored_overrides(&app, backed, &available_vpn_apps(apps))?;
    let placement = place(apps, &app, &backed.pool, &backed.shares, &[])?;
    if !crate::storage::mounted_exactly(&apps.storage, &placement.dataset, &placement.data_path) {
        return Err(Refusal(
            "pool-not-found",
            format!("{}'s data isn't on a restored pool", app.name),
        ));
    }
    let mut secrets = BTreeMap::new();
    for name in render::secret_names(&app) {
        let kept = backed
            .secrets
            .get(&name)
            .filter(|v| !v.is_empty() && v.len() <= 256 && v.chars().all(|c| c.is_ascii_graphic()));
        secrets.insert(
            name,
            match kept {
                Some(v) => v.clone(),
                None => random_secret()?,
            },
        );
    }
    let mut taken = taken_ports(apps, &id);
    taken.extend(app.network.lan_ports.iter().map(|p| p.port));
    let on_host = |service: &str| {
        app.network
            .host
            .as_ref()
            .is_some_and(|h| h.service == service)
    };
    let web_port = match &app.web {
        Some(web) if on_host(&web.service) => Some(web.port),
        Some(web) => Some(match backed.web_port {
            Some(p) if !taken.contains(&p) && !RESERVED_PORTS.contains(&p) => p,
            _ => choose_port(web.port, &taken),
        }),
        None => None,
    };
    let gpu = match app.devices.gpu {
        GpuUse::None => false,
        GpuUse::Optional => backed.gpu && gpu_available(),
        GpuUse::Required => gpu_available(),
    };
    let coral = resolve_optional_hardware(
        app.devices.coral,
        backed.coral,
        !detect_coral_devices().is_empty(),
    );
    let other_lan_ips = other_catalogue_lan_ips(apps, &id);
    let (lan_address, lan_network) = match backed
        .lan_address
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(addr) => {
            let mv = app.network.macvlan.as_ref().ok_or_else(|| {
                Refusal(
                    "backup-invalid",
                    format!("{} does not allow a dedicated LAN address", app.name),
                )
            })?;
            docker_storage(apps, &backed.pool)?;
            runtime::ensure_docker()?;
            let (net, ip) =
                custom::ensure_catalogue_lan(&id, &mv.service, addr, &other_lan_ips, true)?;
            (Some(ip), Some(net))
        }
        None => (None, None),
    };
    let installed = Installed {
        id: id.clone(),
        name: app.name.clone(),
        version: app.version.clone(),
        sha256,
        catalogue,
        pool: backed.pool.clone(),
        dataset: placement.dataset.clone(),
        data_path: placement.data_path.clone(),
        storage: placement.storage,
        shares: placement.shares,
        gpu,
        coral,
        lan_address,
        lan_network,
        web_port,
        secrets,
        password_added: backed.password_added,
        env_overrides: backed.env_overrides.clone(),
        memory_mb: backed.memory_mb,
        update_policy: backed.update_policy,
        advanced: backed.effective_advanced(),
        backup_id: backed.backup_id.clone(),
    };
    let outcome = (|| {
        let uid = ids(APPS_USER, false)
            .ok_or_else(|| Refusal("internal", format!("no {APPS_USER} account")))?;
        let gid = ids(SHARE_GROUP, true)
            .ok_or_else(|| Refusal("internal", format!("no {SHARE_GROUP} group")))?;
        let eff_uid = installed.advanced.uid.unwrap_or(uid);
        let eff_gid = installed.advanced.gid.unwrap_or(gid);
        prepare_folders(&app, &installed, eff_uid, eff_gid)?;
        for (key, declared) in &app.storage {
            if declared.kind == StorageKind::Share
                && declared.access == Access::Rw
                && !is_smart(&installed, key)
                && let Some(path) = installed.storage.get(key)
            {
                let _ = prepare_shared_permissions(Path::new(path), gid);
            }
        }
        let compose = render_for(apps, &app, &installed)?;
        apps.save(&installed, &template, &compose)?;
        docker_storage(apps, &installed.pool)?;
        runtime::ensure_docker()?;
        let quiet: ProgressFn = std::sync::Arc::new(|_| {});
        runtime::pull(&id, &apps.compose_file(&id), &quiet)?;
        runtime::compose(
            &id,
            &apps.compose_file(&id),
            &["up", "--detach", "--remove-orphans"],
        )?;
        let services: Vec<String> = app.services.keys().cloned().collect();
        runtime::wait_healthy(
            &id,
            &apps.compose_file(&id),
            &services,
            Duration::from_secs(u64::from(app.health.timeout_seconds)),
        )
    })();
    if let Err(e) = outcome {
        let file = apps.compose_file(&id);
        runtime::cleanup_project(&id, &file);
        let _ = std::fs::remove_dir_all(apps.dir(&id));
        return Err(e);
    }
    sync_firewall(apps);
    Ok(json!({ "installed": id, "version": app.version }))
}

/// Docker's own files (images, container layers) live in a dataset on the
/// pool of the first app, never on the boot drive: images alone can fill a
/// small system disk. Set once, before Docker first starts.
const DOCKER_CONFIG: &str = "/etc/docker/daemon.json";

fn fresh_engine(path: &Path) -> Result<std::path::PathBuf, Refusal> {
    use std::os::unix::fs::DirBuilderExt;
    let engine = path.join(format!("engine-{}", random_secret()?));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&engine)
        .map_err(|e| Refusal("app-storage", e.to_string()))?;
    Ok(engine)
}

fn docker_storage(apps: &Apps, pool: &str) -> Result<(), Refusal> {
    if Path::new(DOCKER_CONFIG).exists() {
        let path = Apps::docker_root()
            .ok_or_else(|| Refusal("app-storage", "Cannot verify Docker storage".into()))?;
        let dataset = Path::new(&path)
            .strip_prefix(POOL_ROOT)
            .ok()
            .and_then(Path::to_str)
            .filter(|s| s.ends_with("/docker") && s.matches('/').count() == 1)
            .ok_or_else(|| Refusal("app-storage", "Unexpected Docker data root".into()))?;
        if !crate::storage::mounted_exactly(&apps.storage, dataset, &path) {
            return Err(Refusal("app-storage", "Docker dataset unavailable".into()));
        }
        boundary::directory(Path::new(&path))?;
        let engine = Apps::engine_path()
            .ok_or_else(|| Refusal("app-storage", "Missing Docker engine".into()))?;
        boundary::directory(Path::new(&engine))?;
        boundary::check_allocation(&apps.storage, Path::new(&path))?;
        return Ok(());
    }
    let dataset = format!("{pool}/docker");
    let path = format!("{POOL_ROOT}/{dataset}");
    let path = if apps
        .storage
        .workloads()
        .pools
        .iter()
        .any(|p| p.name == pool && p.datasets.contains(&dataset))
    {
        // A reset forgets Docker but preserves the pool. Never run containers
        // or read daemon state left by an earlier installation.
        use std::os::unix::fs::MetadataExt;
        let dir = Path::new(&path);
        boundary::check_allocation(&apps.storage, dir)?;
        let meta = boundary::directory(dir)?
            .0
            .metadata()
            .map_err(|e| Refusal("app-storage", e.to_string()))?;
        if meta.uid() != 0
            || meta.mode() & 0o022 != 0
            || !crate::storage::mounted_exactly(&apps.storage, &dataset, &path)
        {
            return Err(Refusal(
                "app-storage",
                "Cannot verify retained Docker dataset".into(),
            ));
        }
        fresh_engine(dir)?
    } else {
        create_dataset(apps, pool, &dataset, &path)?;
        std::path::PathBuf::from(path)
    };
    std::fs::create_dir_all("/etc/docker")
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    let config = json!({
        "data-root": path,
        "containerd-namespace": "enzimos",
        "log-driver": "local",
        "storage-driver": "overlay2",
    });
    write_private(
        Path::new(DOCKER_CONFIG),
        &serde_json::to_vec_pretty(&config).expect("json"),
    )
}

/// Deletes nothing unless `path` is the data itself.
fn remove_dataset(apps: &Apps, pool: &str, dataset: &str, path: &str) {
    if data::exists(apps, dataset, path).unwrap_or(true)
        && let Err(e) = data::open(apps, dataset, path)
    {
        tracing::warn!(dataset, error = %e.1, "app data was not deleted");
        return;
    }
    match data::kind(apps, pool) {
        Some(PoolKind::Zfs) => {
            let _ = try_run("zfs", &["destroy", "-r", dataset]);
        }
        Some(PoolKind::Btrfs) => {
            let _ = try_run("btrfs", &["subvolume", "delete", path]);
        }
        Some(PoolKind::Array) | None => {}
    }
    let _ = forget_dataset(apps, dataset);
}

fn forget_dataset(apps: &Apps, dataset: &str) -> Result<(), Refusal> {
    apps.storage.update_durable(|s| {
        for p in &mut s.pools {
            p.datasets.retain(|d| d != dataset);
        }
        s.snapshot_policies.remove(dataset);
        Ok(())
    })
}

/// Uninstall must report a failed deletion before forgetting the installation.
fn delete_data(apps: &Apps, installed: &Installed) -> Result<(), Refusal> {
    let dataset = &installed.dataset;
    let pool = &installed.pool;
    let kind = apps
        .storage
        .workloads_checked()?
        .pools
        .iter()
        .find(|p| p.name == *pool)
        .map(|p| p.kind)
        .ok_or_else(|| Refusal("pool-not-found", pool.clone()))?;
    match kind {
        PoolKind::Array => return Err(array_refusal()),
        PoolKind::Zfs => {
            let datasets = run(
                "command-failed",
                "zfs",
                &["list", "-H", "-o", "name", "-r", pool],
            )?;
            if datasets.lines().any(|name| name == dataset) {
                run("command-failed", "zfs", &["destroy", "-r", dataset])?;
            }
        }
        PoolKind::Btrfs => {
            let dir = format!("{POOL_ROOT}/{pool}/.snapshots/app-{}", installed.id);
            let failed = |e: std::io::Error| Refusal("command-failed", e.to_string());
            match crate::safe_fs::open_dir(Path::new(&dir)) {
                Ok(_) => {
                    let names = std::fs::read_dir(&dir)
                        .map_err(failed)?
                        .map(|entry| entry.map(|e| e.file_name()))
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(failed)?;
                    for name in update_snapshots_to_remove(
                        names.into_iter().filter_map(|s| s.into_string().ok()),
                        0,
                    ) {
                        run(
                            "command-failed",
                            "btrfs",
                            &["subvolume", "delete", &format!("{dir}/{name}")],
                        )?;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(failed(e)),
            }
            if Path::new(&installed.data_path)
                .try_exists()
                .map_err(failed)?
            {
                run(
                    "command-failed",
                    "btrfs",
                    &["subvolume", "delete", &installed.data_path],
                )?;
            }
        }
    }
    forget_dataset(apps, dataset)
}

/// `app-update`: `{id, acceptPermissions}`.
pub struct AppUpdate(pub Apps);

impl Provider for AppUpdate {
    fn name(&self) -> &'static str {
        "app-update"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let apps = &self.0;
        let id = param_str(params, "id")?;
        let (installed, old) = apps
            .read(id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
        if backup::running(&format!("app:{id}")) {
            return Err(Refusal(
                "app-busy",
                format!("A backup or restore of {} is in progress", installed.name),
            ));
        }
        let entry = apps.entry(id)?;
        if apps
            .offered(&installed, old.clone(), Some(&entry))
            .0
            .is_none()
        {
            return Err(Refusal(
                "up-to-date",
                format!("{} {} is the newest", installed.name, installed.version),
            ));
        }
        let (new, _) = block(apps.client().app(&entry))?;
        if new.storage.keys().any(|k| !old.storage.contains_key(k)) {
            return Err(Refusal(
                "storage-added",
                format!(
                    "{} {} needs new storage; reinstall it to choose",
                    new.name, new.version
                ),
            ));
        }
        let expansions = old.permissions().expansions(&new.permissions());
        if !expansions.is_empty() && params["acceptPermissions"] != true {
            let what: Vec<String> = expansions
                .iter()
                .map(|x| format!("{} {}", x.kind, x.value).trim().to_owned())
                .collect();
            return Err(Refusal("permissions-expanded", what.join(", ")));
        }
        let mut plan = json!({
            "id": id,
            "name": new.name,
            "from": installed.version,
            "to": new.version,
            "sha256": entry.template.sha256,
            "expansions": expansions,
            "manualMigrations": new.manual_migrations,
            "dataset": installed.dataset,
            "stepIds": ["app-pull", "app-snapshot", "app-start", "app-health", "app-rollback-on-failure"],
        });
        if let Some(image) = installed.effective_advanced().image {
            plan["ownImage"] = json!(image.split('@').next());
        }
        if carries_way_in(id, &apps.installed()) {
            plan["wayIn"] = json!(true);
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                keep_stopped(&apps, &plan, || update(&apps, &plan, &progress))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Runs a change that starts the app to check it, then stops the app again if
/// its owner had stopped it.
fn keep_stopped(
    apps: &Apps,
    plan: &Value,
    change: impl FnOnce() -> Result<Value, Refusal>,
) -> Result<Value, Refusal> {
    let id = param_str(plan, "id")?;
    let marker = apps.compose_file(id).with_file_name(runtime::STOPPED);
    let checking = marker.with_file_name(CHECKING);
    if !marker.exists() && !checking.exists() {
        return change();
    }
    // Starting the app removes the marker. This one outlives a crash.
    write_private(&checking, b"")?;
    let result = change();
    let again = apps.stop_for_owner(id);
    if again.is_ok() {
        let _ = std::fs::remove_file(&checking);
    }
    result.and_then(|done| again.map(|_| done))
}

/// Next to the compose file of an app that its owner stopped, while a change
/// runs it.
const CHECKING: &str = "stop-after-check";

/// Stops the apps again that a crash or a power cut left running after such a
/// change. For a caller that holds [`backup::CHANGE`].
pub(in crate::apps) fn stop_after_checks(apps: &Apps) {
    for (app, _) in apps.installed() {
        let checking = apps.compose_file(&app.id).with_file_name(CHECKING);
        // Its move settles first, which can need the app running.
        if !checking.exists() || backup::Moving::pending(apps, &app.id) {
            continue;
        }
        match apps.stop_for_owner(&app.id) {
            Ok(_) => {
                let _ = std::fs::remove_file(&checking);
            }
            Err(e) => tracing::warn!(id = app.id, error = %e.1, "app not stopped again yet"),
        }
    }
}

/// The snapshots of earlier updates to remove. Keep the newest ones until uninstall.
fn update_snapshots_to_remove(names: impl Iterator<Item = String>, keep: usize) -> Vec<String> {
    let mut ours: Vec<(u64, String)> = names
        .filter_map(|name| {
            let (version, stamp) = name.strip_prefix("update-")?.rsplit_once('-')?;
            // A person's own names can also end in a number, such as a date.
            let ours = !version.is_empty()
                && version
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
                && stamp.len() == 10
                && !stamp.starts_with('0')
                && stamp.bytes().all(|b| b.is_ascii_digit());
            Some((ours.then(|| stamp.parse().ok())??, name))
        })
        .collect();
    ours.sort_unstable();
    ours.truncate(ours.len().saturating_sub(keep));
    ours.into_iter().map(|(_, name)| name).collect()
}

fn prune_update_snapshots(kind: PoolKind, installed: &Installed) {
    match kind {
        PoolKind::Array => {}
        PoolKind::Zfs => {
            let dataset = &installed.dataset;
            let args = [
                "list", "-H", "-t", "snapshot", "-o", "name", "-d", "1", dataset,
            ];
            let list = try_run("zfs", &args).unwrap_or_default();
            let names = list
                .lines()
                .filter_map(|l| l.split_once('@').map(|(_, name)| name.to_owned()));
            for name in update_snapshots_to_remove(names, 3) {
                let _ = try_run("zfs", &["destroy", "-r", &format!("{dataset}@{name}")]);
            }
        }
        PoolKind::Btrfs => {
            let dir = format!(
                "{POOL_ROOT}/{}/.snapshots/app-{}",
                installed.pool, installed.id
            );
            let names = std::fs::read_dir(&dir)
                .into_iter()
                .flatten()
                .filter_map(|e| e.ok()?.file_name().into_string().ok());
            for name in update_snapshots_to_remove(names, 3) {
                let _ = try_run("btrfs", &["subvolume", "delete", &format!("{dir}/{name}")]);
            }
        }
    }
}

fn compose_images(compose: &Value) -> impl Iterator<Item = &str> {
    let services = compose["services"].as_object().into_iter().flatten();
    services.filter_map(|(_, service)| service["image"].as_str())
}

/// The images of `old` that no compose file in `current` names. A tag beside a
/// digest says nothing about the image, so only the digest counts then.
fn replaced_images(old: &Value, current: &[Value]) -> BTreeSet<String> {
    let known = |image: &str| {
        let Some((name, digest)) = image.split_once('@') else {
            return image.to_owned();
        };
        let start = name.rfind('/').map_or(0, |i| i + 1);
        let end = name[start..].find(':').map_or(name.len(), |i| start + i);
        format!("{}@{digest}", &name[..end])
    };
    let needed: BTreeSet<String> = current.iter().flat_map(compose_images).map(known).collect();
    let old = compose_images(old).map(known);
    old.filter(|image| !needed.contains(image)).collect()
}

/// Removes the images an update replaced, unless another app may need them.
/// Docker itself refuses to remove one that a container uses.
fn forget_replaced_images(apps: &Apps, old: &Path) {
    let read = |path: &Path| serde_json::from_slice::<Value>(&std::fs::read(path).ok()?).ok();
    let Ok(records) = apps.installation_records() else {
        return;
    };
    let current: Option<Vec<Value>> = records
        .iter()
        .map(|app| read(&apps.compose_file(&app.id)))
        .collect();
    let (Some(old), Some(current), Ok(custom)) = (read(old), current, custom::images()) else {
        return;
    };
    for image in replaced_images(&old, &current) {
        let id = try_run(
            "docker",
            &["image", "inspect", "--format", "{{.Id}}", &image],
        );
        if id.is_some_and(|id| !custom.contains(id.trim())) {
            let _ = try_run("docker", &["image", "rm", &image]);
        }
    }
}

fn data_deleted(app: &str, pool: &str) -> String {
    let pool = if pool.is_empty() {
        "The pool".to_owned()
    } else {
        format!("The pool “{pool}”")
    };
    format!(
        "{pool} with the data of {app} was deleted. Remove the app. If you have a backup, you can then restore it to another pool."
    )
}

#[test]
fn a_deleted_pool_is_named_only_when_its_name_is_known() {
    assert!(data_deleted("Notes", "media").starts_with("The pool “media” with"));
    assert!(data_deleted("Notes", "").starts_with("The pool with"));
}

fn rollback_time() -> String {
    jiff::Timestamp::now()
        .to_zoned(crate::timezone::current())
        .strftime("%Y-%m-%d %H:%M:%S %Z")
        .to_string()
}

fn snapshot_name(from: &str) -> String {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let version: String = from
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("update-{version}-{stamp}")
}

fn pull_beside(
    apps: &Apps,
    id: &str,
    compose: &Value,
    progress: &ProgressFn,
) -> Result<(), Refusal> {
    let dir = apps.dir(id).join("next");
    private_dir(&dir)?;
    let file = dir.join("compose.json");
    let pulled = write_private(&file, &serde_json::to_vec_pretty(compose).expect("json"))
        .and_then(|()| runtime::pull(id, &file, progress));
    let _ = std::fs::remove_dir_all(&dir);
    pulled
}

fn update(apps: &Apps, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "id")?.to_owned();
    let (mut installed, old) = apps
        .read(&id)
        .ok_or_else(|| Refusal("not-found", id.clone()))?;
    progress("checking");
    let entry = apps.entry(&id)?;
    if Some(entry.template.sha256.as_str()) != plan["sha256"].as_str() {
        discard_staged_env(apps, plan);
        return Err(Refusal(
            "plan-stale",
            "the catalogue changed since the review".into(),
        ));
    }
    let (new, template) = block(apps.client().app(&entry))?;
    let expansions = old.permissions().expansions(&new.permissions());
    if expansions
        != serde_json::from_value::<Vec<enzimos_server_apps::schema::Expansion>>(
            plan["expansions"].clone(),
        )
        .unwrap_or_default()
    {
        return Err(Refusal(
            "plan-stale",
            "the permissions changed since the review".into(),
        ));
    }
    apps.ensure_empty_dataset(&mut installed, &old)?;
    apps.require_data(&installed)?;
    data::open(apps, &installed.dataset, &installed.data_path)?;
    let kind = apps
        .storage
        .workloads()
        .pools
        .iter()
        .find(|p| p.name == installed.pool)
        .map(|p| p.kind)
        .ok_or_else(|| Refusal("pool-not-found", installed.pool.clone()))?;
    let mut next = installed.clone();
    next.version = new.version.clone();
    next.sha256 = entry.template.sha256.clone();
    next.catalogue = entry.sequence;
    next.name = new.name.clone();
    next.password_added = apps.password_added(&installed)
        || installed.first_password().is_none()
            && render::secret_names(&new)
                .iter()
                .any(|name| name == installed.first_password_key());
    for name in render::secret_names(&new) {
        if let std::collections::btree_map::Entry::Vacant(slot) = next.secrets.entry(name) {
            slot.insert(random_secret()?);
        }
    }
    let compose = render_for(apps, &new, &next)?;
    progress("app-pull");
    if let Err(e) = pull_beside(apps, &id, &compose, progress) {
        return Err(Refusal(
            e.0,
            format!(
                "{} {} could not be downloaded ({}). The app and its data stay as they are",
                new.name, new.version, e.1
            ),
        ));
    }
    let file = apps.compose_file(&id);
    let dir = apps.dir(&id);
    let previous = dir.join("previous");
    private_dir(&previous)?;
    for file in ["app.toml", "install.json", "compose.json"] {
        std::fs::copy(dir.join(file), previous.join(file))
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    }
    progress("app-stop");
    let note = backup::Paused::whole(apps, &id)?;
    let stopped = runtime::compose(&id, &file, &["stop"]);
    progress("app-snapshot");
    let since = rollback_time();
    let snapshot = snapshot_name(&installed.version);
    let btrfs_snapshot = format!(
        "{POOL_ROOT}/{}/.snapshots/app-{id}/{snapshot}",
        installed.pool
    );
    let taken = stopped.and_then(|_| match kind {
        PoolKind::Array => Err(array_refusal()),
        PoolKind::Zfs => run(
            "snapshot-failed",
            "zfs",
            &[
                "snapshot",
                "-r",
                &format!("{}@{snapshot}", installed.dataset),
            ],
        ),
        PoolKind::Btrfs => {
            std::fs::create_dir_all(Path::new(&btrfs_snapshot).parent().expect("parent"))
                .map_err(|e| Refusal("snapshot-failed", e.to_string()))?;
            run(
                "snapshot-failed",
                "btrfs",
                &[
                    "subvolume",
                    "snapshot",
                    "-r",
                    &installed.data_path,
                    &btrfs_snapshot,
                ],
            )
        }
    });
    if let Err(e) = taken {
        if let Err(again) = runtime::compose(&id, &file, &["up", "--detach"]) {
            std::mem::forget(note);
            return Err(Refusal(
                e.0,
                format!("{}. The app could not be started again ({})", e.1, again.1),
            ));
        }
        return Err(e);
    }
    let services: Vec<String> = new.services.keys().cloned().collect();
    let attempt = (|| {
        let uid = next
            .advanced
            .uid
            .unwrap_or_else(|| ids(APPS_USER, false).unwrap_or(0));
        let gid = next
            .advanced
            .gid
            .unwrap_or_else(|| ids(SHARE_GROUP, true).unwrap_or(0));
        prepare_folders(&new, &next, uid, gid)?;
        apps.save(&next, &template, &compose)?;
        progress("app-start");
        runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"])?;
        progress("app-health");
        runtime::wait_healthy(
            &id,
            &file,
            &services,
            Duration::from_secs(u64::from(new.health.timeout_seconds)),
        )
    })();
    let Err(failure) = attempt else {
        prune_update_snapshots(kind, &installed);
        forget_replaced_images(apps, &previous.join("compose.json"));
        return Ok(
            json!({ "updated": id, "from": installed.version, "to": new.version, "snapshot": snapshot }),
        );
    };
    progress("app-rollback");
    let _ = runtime::compose(&id, &file, &["down", "--remove-orphans"]);
    let restored = match kind {
        PoolKind::Array => Err(array_refusal()),
        PoolKind::Zfs => run(
            "rollback-failed",
            "zfs",
            &[
                "rollback",
                "-r",
                &format!("{}@{snapshot}", installed.dataset),
            ],
        )
        .map(drop),
        PoolKind::Btrfs => run(
            "rollback-failed",
            "btrfs",
            &["subvolume", "delete", &installed.data_path],
        )
        .and_then(|_| {
            run(
                "rollback-failed",
                "btrfs",
                &[
                    "subvolume",
                    "snapshot",
                    &btrfs_snapshot,
                    &installed.data_path,
                ],
            )
        })
        .map(drop),
    };
    if let Err(e) = restored.and_then(|()| restore_definition(&dir)) {
        return Err(incomplete_rollback(&file, "update-rollback-failed", e));
    }
    let services_old: Vec<String> = old.services.keys().cloned().collect();
    let notice = format!(" The app's own folder is back to its state at {since}.");
    let back = runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"])
        .map(drop)
        .and_then(|()| {
            runtime::wait_healthy(
                &id,
                &file,
                &services_old,
                Duration::from_secs(u64::from(old.health.timeout_seconds)),
            )
        });
    if back.is_err() {
        std::mem::forget(note);
    }
    match back {
        Ok(()) => Err(Refusal(
            "update-rolled-back",
            format!(
                "{} {} did not start ({}); {} is running again.{notice}",
                new.name, new.version, failure.1, installed.version
            ),
        )),
        Err(e) => Err(Refusal(
            "update-rollback-failed",
            format!(
                "{} {} did not start ({}), and the earlier version did not restart: {}.{notice}",
                new.name, new.version, failure.1, e.1
            ),
        )),
    }
}

/// `app-configure`: storage, GPU, Coral and dedicated LAN address. Changes which
/// shares an installed app uses and whether it uses the GPU, then restarts
/// it; its own data stays where it is.
pub struct AppConfigure(pub Apps);

fn configured(
    apps: &Apps,
    id: &str,
    params: &Value,
) -> Result<(Installed, App, Placement, bool), Refusal> {
    let (installed, app) = apps
        .read(id)
        .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
    let choices: BTreeMap<String, String> =
        serde_json::from_value(params["storage"].clone()).unwrap_or_default();
    let placement = place(apps, &app, &installed.pool, &choices, &[])?;
    let gpu = match app.devices.gpu {
        GpuUse::None => false,
        GpuUse::Optional => params["gpu"] == true && gpu_available(),
        GpuUse::Required => true,
    };
    Ok((installed, app, placement, gpu))
}

fn device_choices(
    apps: &Apps,
    installed: &Installed,
    app: &App,
    p: &Value,
    create: bool,
) -> Result<(bool, Option<String>, Option<String>), Refusal> {
    let requested = match p.get("coral") {
        None => installed.coral,
        Some(Value::Bool(value)) => *value,
        _ => {
            return Err(Refusal(
                "request-invalid",
                "Choose whether to use Coral".into(),
            ));
        }
    };
    let coral = match app.devices.coral {
        GpuUse::None => false,
        GpuUse::Required => true,
        GpuUse::Optional => requested,
    };
    if coral && detect_coral_devices().is_empty() {
        return Err(Refusal("no-coral", "Connect the Coral device first".into()));
    }
    let addr = match p.get("lanAddress") {
        None => installed.lan_address.clone(),
        Some(Value::String(v)) if v.trim().is_empty() => None,
        Some(Value::String(v)) => Some(v.trim().to_owned()),
        _ => return Err(Refusal("request-invalid", "Expected a LAN address".into())),
    };
    if addr == installed.lan_address {
        return Ok((coral, addr, installed.lan_network.clone()));
    }
    let Some(address) = addr else {
        return Ok((coral, None, None));
    };
    let mv = app
        .network
        .macvlan
        .as_ref()
        .ok_or_else(|| Refusal("request-invalid", "Dedicated address unsupported".into()))?;
    let (network, ip) = custom::ensure_catalogue_lan(
        &installed.id,
        &mv.service,
        &address,
        &other_catalogue_lan_ips(apps, &installed.id),
        create,
    )?;
    Ok((coral, Some(ip), Some(network)))
}
impl Provider for AppConfigure {
    fn name(&self) -> &'static str {
        "app-configure"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let (installed, app, placement, gpu) = configured(&self.0, id, params)?;
        let (coral, lan, network) = device_choices(&self.0, &installed, &app, params, false)?;
        let old_advanced = installed.effective_advanced();
        let mut next_advanced = if params.get("advanced").is_some_and(|v| !v.is_null()) {
            parse_advanced(params)?
        } else {
            old_advanced.clone()
        };
        // Preserve existing secret values when the write-only UI sends an empty
        // string for a key that is already configured on the app.
        for (k, v) in &mut next_advanced.env {
            if v.is_empty()
                && let Some(existing) = old_advanced.env.get(k)
            {
                *v = existing.clone();
            }
        }
        let taken = taken_ports(&self.0, id);
        let vpn_apps = available_vpn_apps(&self.0);
        policy::check_advanced_config(&app, &next_advanced, &taken, MAX_APP_MEMORY_MB, &vpn_apps)
            .map_err(|msg| Refusal("policy", msg))?;
        pin_image(&mut next_advanced, custom::image_digest)?;
        let _extra_mounts =
            resolve_extra_mounts(&self.0, &next_advanced.extra_mounts, &[], None, false)?;
        if next_advanced.network_mode == Some(NetworkModeOverride::VpnContainer)
            && let Some(vpn_app) = &next_advanced.vpn_app
        {
            let _ = resolve_vpn_container(&self.0, vpn_app)?;
        }
        let diff = old_advanced.diff(&next_advanced);
        if placement.shares == installed.shares
            && gpu == installed.gpu
            && coral == installed.coral
            && lan == installed.lan_address
            && next_advanced == old_advanced
        {
            return Err(Refusal("unchanged", "nothing to change".into()));
        }
        let env_token = stage_env_secrets(&self.0, &next_advanced.env)?;
        let redacted_next = next_advanced.redacted();
        let prev_adv_hash = advanced_hash(&old_advanced);
        let changes: Vec<Value> = app
            .storage
            .iter()
            .filter(|(key, _)| installed.shares.get(*key) != placement.shares.get(*key))
            .map(|(key, s)| {
                json!({
                    "key": key, "label": s.label,
                    "access": if s.access == Access::Rw { "rw" } else { "ro" },
                    "from": installed.shares.get(key).map(|c| choice_name(c)),
                    "to": placement.shares.get(key).map(|c| choice_name(c)),
                    "person": person_for(s.access, placement.shares.get(key)),
                })
            })
            .collect();
        let mut plan = json!({
            "id": id,
            "name": installed.name,
            "storage": changes,
            "choices": placement.shares,
            "gpu": { "from": installed.gpu, "to": gpu },
            "coral":{"from":installed.coral,"to":coral},
            "lanAddress":{"from":installed.lan_address,"to":lan},
            "lanNetwork":network,
            "advanced": serde_json::to_value(&redacted_next).unwrap_or(Value::Null),
            "envToken": env_token,
            "previousAdvancedHash": prev_adv_hash,
            "diff": diff,
            "dataset": installed.dataset,
            "stepIds": ["app-configure", "app-start", "app-health"],
        });
        // Too little memory can stop it long after the start was checked.
        if is_way_in(&app) || carries_way_in(id, &self.0.installed()) {
            plan["wayIn"] = json!(true);
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                keep_stopped(&apps, &plan, || configure(&apps, &plan, &progress))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn configure(apps: &Apps, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "id")?.to_owned();
    let params = json!({ "storage": plan["choices"], "gpu": plan["gpu"]["to"],"coral":plan["coral"]["to"],"lanAddress":plan["lanAddress"]["to"].as_str().unwrap_or_default() });
    let (installed, app, placement, gpu) = configured(apps, &id, &params)?;
    if gpu != (plan["gpu"]["to"] == true) {
        discard_staged_env(apps, plan);
        return Err(Refusal(
            "plan-stale",
            "the GPU changed since the review".into(),
        ));
    }
    let (coral, lan, network) = device_choices(apps, &installed, &app, &params, true)?;
    if json!(installed.coral) != plan["coral"]["from"]
        || json!(network) != plan["lanNetwork"]
        || json!(installed.lan_address) != plan["lanAddress"]["from"]
        || json!(coral) != plan["coral"]["to"]
    {
        discard_staged_env(apps, plan);
        return Err(Refusal("plan-stale", "Hardware or network changed".into()));
    }
    if let Some(expected_hash) = plan["previousAdvancedHash"].as_str()
        && advanced_hash(&installed.effective_advanced()) != expected_hash
    {
        discard_staged_env(apps, plan);
        return Err(Refusal(
            "plan-stale",
            "App settings changed since the review".into(),
        ));
    }
    data::open(apps, &installed.dataset, &installed.data_path)?;
    progress("app-configure");
    let dir = apps.dir(&id);
    let template = std::fs::read(dir.join("app.toml"))
        .map_err(|e| Refusal("state-read-failed", e.to_string()))?;
    let previous = dir.join("previous");
    private_dir(&previous)?;
    for file in ["app.toml", "install.json", "compose.json"] {
        std::fs::copy(dir.join(file), previous.join(file))
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    }
    let mut next_advanced = if plan.get("advanced").is_some_and(|v| !v.is_null()) {
        parse_advanced(plan)?
    } else {
        installed.effective_advanced()
    };
    let staged_env = take_staged_env(apps, plan)?;
    if !staged_env.is_empty() {
        next_advanced.env = staged_env;
    }
    let mut next = installed.clone();
    next.storage = placement.storage;
    next.shares = placement.shares;
    next.gpu = gpu;
    next.coral = coral;
    next.lan_address = lan;
    next.lan_network = network;
    if next_advanced.network_mode == Some(NetworkModeOverride::VpnContainer) {
        next.web_port = None;
    } else if let Some(wp) = next_advanced.web_port {
        next.web_port = Some(wp);
    } else if next.web_port.is_none()
        && let Some(web) = &app.web
    {
        let taken = taken_ports(apps, &id);
        next.web_port = Some(choose_port(web.port, &taken));
    }
    next.env_overrides = next_advanced.env.clone();
    next.memory_mb = next_advanced.memory_mb;
    next.advanced = next_advanced;
    let file = apps.compose_file(&id);
    let services: Vec<String> = app.services.keys().cloned().collect();
    let attempt = (|| {
        let compose = render_for(apps, &app, &next)?;
        let uid = next
            .advanced
            .uid
            .unwrap_or_else(|| ids(APPS_USER, false).unwrap_or(0));
        let gid = next
            .advanced
            .gid
            .unwrap_or_else(|| ids(SHARE_GROUP, true).unwrap_or(0));
        prepare_folders(&app, &next, uid, gid)?;
        apps.save(&next, &template, &compose)?;
        progress("app-start");
        runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"])?;
        progress("app-health");
        runtime::wait_healthy(
            &id,
            &file,
            &services,
            Duration::from_secs(u64::from(app.health.timeout_seconds)),
        )
    })();
    let Err(failure) = attempt else {
        sync_firewall(apps);
        return Ok(json!({ "configured": id }));
    };
    // Back to the settings and folder ownership it had; its data was never touched.
    let old_uid = installed
        .effective_advanced()
        .uid
        .unwrap_or_else(|| ids(APPS_USER, false).unwrap_or(0));
    let old_gid = installed
        .effective_advanced()
        .gid
        .unwrap_or_else(|| ids(SHARE_GROUP, true).unwrap_or(0));
    let _ = prepare_folders(&app, &installed, old_uid, old_gid);
    for name in ["app.toml", "install.json", "compose.json"] {
        let _ = std::fs::copy(previous.join(name), dir.join(name));
    }
    let _ = runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"]);
    sync_firewall(apps);
    Err(Refusal(
        "configure-rolled-back",
        format!(
            "{} did not start with the new settings ({}); it runs with its previous settings again",
            installed.name, failure.1
        ),
    ))
}

fn stop_and_forget_images(apps: &Apps, id: &str) -> Result<(), Refusal> {
    // Never `--volumes`: a chosen folder's volume is the share itself, and
    // Docker empties a volume it removes. A volume left behind holds nothing.
    runtime::compose(id, &apps.compose_file(id), &["down", "--remove-orphans"])?;
    if let Some((_, app)) = apps.read(id) {
        for service in app.services.values() {
            let _ = try_run("docker", &["image", "rm", &service.image]);
        }
    }
    Ok(())
}

/// Uninstalls an app whose storage is going away with its pool: stops it and
/// forgets it. Its data is left to the caller.
pub fn uninstall(apps: &Apps, id: &str) -> Result<(), Refusal> {
    stop_and_forget_images(apps, id)?;
    forget_installation(apps, id)
}

fn forget_installation(apps: &Apps, id: &str) -> Result<(), Refusal> {
    backup::Moving::forget(apps, id)?;
    // First out of the way as a whole, so that a cut leaves no half of an app.
    let removed = apps.state.join("removed").join(id);
    let clear = || match std::fs::remove_dir_all(&removed) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    };
    clear()
        .and_then(|()| std::fs::create_dir_all(apps.state.join("removed")))
        .and_then(|()| match std::fs::rename(apps.dir(id), &removed) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => clear(),
        })
        .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    backup::forget(apps, &format!("app:{id}"));
    sync_firewall(apps);
    Ok(())
}

pub(crate) fn docker_home(root: &str) -> Option<&str> {
    root.strip_prefix(POOL_ROOT)?
        .strip_prefix('/')?
        .strip_suffix("/docker")
}

// If the destroyed home held Docker itself, its containers are inaccessible
// with that engine. Retire the local configuration so installs can start again.
fn no_docker_after_destroy() -> Result<bool, Refusal> {
    let root = Apps::docker_root();
    if root
        .as_deref()
        .and_then(docker_home)
        .is_some_and(crate::storage::smart_pools::workloads::destroyed_home)
    {
        crate::storage::run(
            "docker-unavailable",
            "systemctl",
            &["disable", "--now", "docker.service", "docker.socket"],
        )?;
        match std::fs::remove_file(DOCKER_CONFIG) {
            Ok(()) => (),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(Refusal("state-write-failed", e.to_string())),
        }
    }
    if Path::new(DOCKER_CONFIG).exists() {
        return Ok(false);
    }
    // A stopped socket unit can leave its socket file behind.
    let states = try_run(
        "systemctl",
        &[
            "show",
            "--property=ActiveState",
            "--value",
            "docker.service",
            "docker.socket",
        ],
    );
    Ok(states.is_some_and(|states| {
        let mut states = states.split_whitespace();
        let stopped = |state| matches!(state, Some("inactive" | "failed"));
        stopped(states.next()) && stopped(states.next()) && states.next().is_none()
    }))
}

/// `app-remove`: `{id, keepData}`.
pub struct AppRemove(pub Apps);

impl Provider for AppRemove {
    fn name(&self) -> &'static str {
        "app-remove"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let (installed, _) = self
            .0
            .read(id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
        let keep = params["keepData"] != false;
        let local = crate::storage::smart_pools::workloads::destroyed_home(&installed.pool);
        Ok(json!({
            "id": id,
            "name": installed.name,
            "keepData": (!local).then_some(keep),
            "removeLocalOnly": local,
            "dataset": installed.dataset,
            "installation": self.0.installation(id),
            "stepIds": if local {
                json!(["app-remove-stop"])
            } else if keep {
                json!(["app-remove-stop", "app-keep-data"])
            } else {
                json!(["app-remove-stop", "app-delete-data"])
            },
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "id")?.to_owned();
                backup::before_removal(&apps, &format!("app:{id}"))
                    .map_err(|e| Refusal("app-storage", e))?;
                let (installed, _) = apps
                    .read(&id)
                    .ok_or_else(|| Refusal("not-found", id.clone()))?;
                let installation = apps.installation(&id);
                if installation.is_none()
                    || plan["installation"].as_str() != installation.as_deref()
                    || plan["dataset"].as_str() != Some(installed.dataset.as_str())
                {
                    return Err(Refusal(
                        "plan-stale",
                        "the app was moved or installed again since the review".into(),
                    ));
                }
                let local = crate::storage::smart_pools::workloads::destroyed_home(&installed.pool);
                if local != (plan["removeLocalOnly"] == true) {
                    return Err(Refusal("plan-stale", "Review the app removal again".into()));
                }
                if local {
                    progress("app-remove-stop");
                    if !no_docker_after_destroy()? {
                        runtime::compose(
                            &id,
                            &apps.compose_file(&id),
                            &["down", "--remove-orphans"],
                        )?;
                    }
                    forget_installation(&apps, &id)?;
                    return Ok(json!({ "removed": id, "removeLocalOnly": true }));
                }
                if plan["keepData"] != false
                    && (crate::storage::smart_pools::workloads::is_alias(&installed.pool)
                        || apps
                            .storage
                            .durable_checked()?
                            .pools
                            .iter()
                            .any(|p| p.name == installed.pool))
                {
                    apps.storage.require_open(&installed.dataset)?;
                    if data::exists(&apps, &installed.dataset, &installed.data_path)? {
                        if data::kind(&apps, &installed.pool) != Some(PoolKind::Btrfs) {
                            data::open(&apps, &installed.dataset, &installed.data_path)?;
                        }
                        let path = apps.kept_record(&installed.dataset, &installed.data_path)?;
                        private_dir(&apps.state.join("kept"))?;
                        write_private(&path, &serde_json::to_vec(&installed).expect("json"))?;
                    }
                }
                if plan["keepData"] == false {
                    apps.storage.require_open(&installed.dataset)?;
                    if data::exists(&apps, &installed.dataset, &installed.data_path)? {
                        data::open(&apps, &installed.dataset, &installed.data_path)?;
                    }
                }
                progress("app-remove-stop");
                stop_and_forget_images(&apps, &id)?;
                if plan["keepData"] == false {
                    progress("app-delete-data");
                    delete_data(&apps, &installed)?;
                }
                forget_installation(&apps, &id)?;
                Ok(json!({ "removed": id, "dataKept": plan["keepData"] != false }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// `app-update-policy`: `{id, policy: "off" | "notify" | "auto"}`. Sets whether scheduled checks
/// notify or automatically apply updates for an installed app without restarting its containers.
pub struct AppUpdatePolicySet(pub Apps);

impl Provider for AppUpdatePolicySet {
    fn name(&self) -> &'static str {
        "app-update-policy"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let (installed, _) = self
            .0
            .read(id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
        let policy: AppUpdatePolicy = serde_json::from_value(params["policy"].clone())
            .map_err(|_| Refusal("request-invalid", "Choose off, notify or auto".into()))?;
        let mut plan = json!({
            "id": id,
            "name": installed.name,
            "from": installed.update_policy,
            "to": policy,
            "stepIds": ["app-update-policy"],
        });
        if policy == AppUpdatePolicy::Auto && carries_way_in(id, &self.0.installed()) {
            plan["wayIn"] = json!(true);
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "id")?.to_owned();
                let policy: AppUpdatePolicy = serde_json::from_value(plan["to"].clone())
                    .map_err(|_| Refusal("plan-invalid", "invalid update policy".into()))?;
                let (mut installed, _) = apps
                    .read(&id)
                    .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
                progress("app-update-policy");
                installed.update_policy = policy;
                write_private(
                    &apps.dir(&id).join("install.json"),
                    &serde_json::to_vec_pretty(&installed).expect("json"),
                )?;
                Ok(json!({ "id": id, "policy": policy }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Copies an app's data directory into a freshly created destination dataset or subvolume,
/// preserving ownership, permissions, timestamps, links and extended attributes. The copy is on
/// the disks when this returns, because the original can be deleted next.
fn copy_app_data(from: &str, to: &str, zfs_pool: Option<&str>) -> Result<(), Refusal> {
    // Opened first, so that it also tells of writes that fail meanwhile.
    let root = std::fs::File::open(to).map_err(|e| Refusal("copy-failed", e.to_string()))?;
    let src = format!("{}/.", from.trim_end_matches('/'));
    let dst = format!("{}/", to.trim_end_matches('/'));
    run(
        "copy-failed",
        "cp",
        &["-a", "--sparse=auto", "--", &src, &dst],
    )?;
    rustix::fs::syncfs(&root).map_err(|e| Refusal("copy-failed", e.to_string()))?;
    if let Some(pool) = zfs_pool {
        run("copy-failed", "zpool", &["sync", pool])?;
    }
    verify_app_copy(&src, &dst)
}

fn verify_app_copy(src: &str, dst: &str) -> Result<(), Refusal> {
    let changes = run(
        "copy-failed",
        "rsync",
        &[
            "--dry-run",
            "--checksum",
            "--itemize-changes",
            "--delete",
            "-rlHD",
            "--",
            src,
            dst,
        ],
    )?;
    if !changes.is_empty() {
        return Err(Refusal("copy-failed", "App data did not match".into()));
    }
    Ok(())
}

fn dir_size_bytes(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(meta) = entry.path().symlink_metadata() else {
                continue;
            };
            if meta.is_file() {
                total = total.saturating_add(meta.len());
            } else if meta.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    total
}

fn required_move_bytes(source_bytes: u64) -> u64 {
    let margin = (source_bytes / 10).max(64 * 1024 * 1024);
    source_bytes.saturating_add(margin)
}

fn check_move_space(from_path: &Path, target_pool: &str, to_path: &Path) -> Result<(), Refusal> {
    let Some(target_root) = to_path.parent() else {
        return Ok(());
    };
    if !from_path.exists() || !target_root.exists() {
        return Ok(());
    }
    let src_bytes = dir_size_bytes(from_path);
    let needed = required_move_bytes(src_bytes);
    if let Ok(stat) = rustix::fs::statvfs(target_root) {
        let avail = stat.f_bavail.saturating_mul(stat.f_frsize);
        if avail < needed {
            return Err(Refusal(
                "insufficient-space",
                format!(
                    "{target_pool} has insufficient free space ({avail} B free, needs at least {needed} B)"
                ),
            ));
        }
    }
    Ok(())
}

fn protection_rank(layout: enzimos_server_protocol::PoolLayout) -> u8 {
    use enzimos_server_protocol::PoolLayout;
    match layout {
        PoolLayout::Single | PoolLayout::Independent => 0,
        PoolLayout::Snapraid => 1,
        PoolLayout::Mirror | PoolLayout::Raidz1 => 2,
        PoolLayout::Raidz2 => 3,
    }
}

fn move_protection_warning(
    from: Option<enzimos_server_protocol::PoolLayout>,
    to: Option<enzimos_server_protocol::PoolLayout>,
) -> Option<&'static str> {
    let to_rank = protection_rank(to?);
    if to_rank == 0 {
        Some("unprotected")
    } else if from.is_some_and(|f| to_rank < protection_rank(f)) {
        Some("less-protected")
    } else {
        None
    }
}

/// `app-move`: `{id, pool}`. Moves an installed app's own data dataset to
/// another pool or active Smart Pool workload home. Stops the app during the
/// copy, starts and health-checks on the new location, and rolls back to the
/// original dataset on any failure before cleaning up the old dataset.
pub struct AppMove(pub Apps);

impl Provider for AppMove {
    fn name(&self) -> &'static str {
        "app-move"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let apps = &self.0;
        let id = param_str(params, "id")?;
        let (installed, app) = apps
            .read(id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
        let target_pool = param_str(params, "pool")?;
        if target_pool == installed.pool {
            return Err(Refusal(
                "unchanged",
                format!("{} is already on {target_pool}", installed.name),
            ));
        }
        let workloads = apps.storage.workloads();
        let from_layout = workloads
            .pools
            .iter()
            .find(|p| p.name == installed.pool)
            .map(|p| p.layout);
        let to_pool_info = workloads.pools.iter().find(|p| p.name == target_pool);
        if to_pool_info.is_some_and(|p| p.kind == PoolKind::Array) {
            return Err(array_refusal());
        }
        if let Some(pool) = backup::Moving::waits_for(apps, &installed) {
            return Err(Refusal(
                "app-storage",
                format!(
                    "The last move of {} left a copy on {pool} that still has to be removed. Make sure that {pool} is connected and open, then try again in a few minutes",
                    installed.name
                ),
            ));
        }
        if backup::Moving::pending(apps, id) {
            return Err(Refusal(
                "app-storage",
                format!(
                    "The last move of {} was interrupted. Start the app and try again in a few minutes",
                    installed.name
                ),
            ));
        }
        let placement = place(apps, &app, target_pool, &installed.shares, &[])?;
        boundary::check_allocation(&apps.storage, Path::new(&placement.data_path))?;
        if data::exists(apps, &placement.dataset, &placement.data_path)? {
            return Err(Refusal(
                "name-taken",
                format!("{} already exists", placement.dataset),
            ));
        }
        check_move_space(
            Path::new(&installed.data_path),
            target_pool,
            Path::new(&placement.data_path),
        )?;
        let protection_warning =
            move_protection_warning(from_layout, to_pool_info.map(|p| p.layout));
        Ok(json!({
            "id": id,
            "name": installed.name,
            "fromPool": installed.pool,
            "toPool": target_pool,
            "fromDataset": installed.dataset,
            "toDataset": placement.dataset,
            "fromPath": installed.data_path,
            "toPath": placement.data_path,
            "downtimeNotice": true,
            "protectionWarning": protection_warning,
            "stepIds": [
                "app-stop",
                "app-dataset",
                "app-copy",
                "app-start",
                "app-health",
                "app-cleanup",
            ],
        }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                keep_stopped(&apps, &plan, || move_app(&apps, &plan, &progress))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

fn restore_definition(dir: &Path) -> Result<(), Refusal> {
    for name in ["app.toml", "compose.json", "install.json"] {
        let body = std::fs::read(dir.join("previous").join(name))
            .map_err(|e| Refusal("state-read-failed", format!("Cannot read {name}: {e}")))?;
        write_private(&dir.join(name), &body)?;
    }
    Ok(())
}

fn incomplete_rollback(file: &Path, code: &'static str, cause: Refusal) -> Refusal {
    let mut why = format!(
        "The app was left stopped because going back failed. {}",
        cause.1
    );
    if let Err(e) = write_private(&file.with_file_name(runtime::STOPPED), b"") {
        why.push_str(&format!(" Could not save the stopped state. {}", e.1));
    }
    Refusal(code, why)
}

fn move_app(apps: &Apps, plan: &Value, progress: &ProgressFn) -> Result<Value, Refusal> {
    let id = param_str(plan, "id")?.to_owned();
    let target_pool = param_str(plan, "pool")
        .or_else(|_| param_str(plan, "toPool"))?
        .to_owned();
    let (installed, app) = apps
        .read(&id)
        .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
    if Some(installed.pool.as_str()) != plan["fromPool"].as_str() {
        return Err(Refusal(
            "plan-stale",
            "the app moved since the review".into(),
        ));
    }
    let placement = place(apps, &app, &target_pool, &installed.shares, &[])?;
    if Some(placement.dataset.as_str()) != plan["toDataset"].as_str() {
        return Err(Refusal(
            "plan-stale",
            "the storage changed since the review".into(),
        ));
    }
    data::open(apps, &installed.dataset, &installed.data_path)?;
    let source = data::volume(apps, &installed.dataset, &installed.data_path)?;
    check_move_space(
        Path::new(&installed.data_path),
        &target_pool,
        Path::new(&placement.data_path),
    )?;
    let dir = apps.dir(&id);
    let template = std::fs::read(dir.join("app.toml"))
        .map_err(|e| Refusal("state-read-failed", e.to_string()))?;
    let previous = dir.join("previous");
    private_dir(&previous)?;
    for file in ["app.toml", "install.json", "compose.json"] {
        std::fs::copy(dir.join(file), previous.join(file))
            .map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    }
    let file = apps.compose_file(&id);
    let services: Vec<String> = app.services.keys().cloned().collect();
    let mut next = installed.clone();
    next.pool = target_pool.clone();
    next.dataset = placement.dataset.clone();
    next.data_path = placement.data_path.clone();
    next.storage = placement.storage;

    if data::exists(apps, &next.dataset, &next.data_path)? {
        return Err(Refusal(
            "name-taken",
            format!("{} already exists", next.dataset),
        ));
    }
    let mut recorded = false;
    let mut started = None;
    progress("app-stop");
    let note = backup::Paused::whole(apps, &id)?;
    if let Err(e) = runtime::compose(&id, &file, &["down", "--remove-orphans"]) {
        std::mem::forget(note);
        return Err(e);
    }

    let attempt = (|| {
        progress("app-dataset");
        data::open_same(apps, &installed.dataset, &installed.data_path, &source)?;
        create_volume(apps, &target_pool, &next.dataset, &next.data_path)?;
        data::open(apps, &next.dataset, &next.data_path)?;
        let target = data::volume(apps, &next.dataset, &next.data_path)?;
        backup::Moving::note(apps, &installed, &next, &source, &target)?;
        recorded = true;
        adopt_dataset(apps, &target_pool, &next.dataset)?;
        progress("app-copy");
        let workloads = apps.storage.workloads();
        let zfs = workloads
            .pools
            .iter()
            .any(|p| p.name == target_pool && p.kind == PoolKind::Zfs);
        copy_app_data(
            &installed.data_path,
            &next.data_path,
            zfs.then_some(target_pool.as_str()),
        )?;
        let compose = render_for(apps, &app, &next)?;
        apps.save(&next, &template, &compose)?;
        started = Some(rollback_time());
        progress("app-start");
        runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"])?;
        progress("app-health");
        runtime::wait_healthy(
            &id,
            &file,
            &services,
            Duration::from_secs(u64::from(app.health.timeout_seconds)),
        )
    })();

    if let Err(failure) = attempt {
        progress("app-rollback");
        let _ = runtime::compose(&id, &file, &["down", "--remove-orphans"]);
        if let Err(e) = restore_definition(&dir)
            .and_then(|()| data::open_same(apps, &installed.dataset, &installed.data_path, &source))
        {
            return Err(incomplete_rollback(&file, "move-rollback-failed", e));
        }
        let notice = if recorded {
            backup::Moving::end(apps, &next);
            started
                .map(|at| format!(" The app's own folder is back to its state at {at}."))
                .unwrap_or_default()
        } else {
            format!(
                " No data was removed from {} because the move could not verify its identity.",
                next.dataset
            )
        };
        let back = runtime::compose(&id, &file, &["up", "--detach", "--remove-orphans"])
            .map(drop)
            .and_then(|()| {
                runtime::wait_healthy(
                    &id,
                    &file,
                    &services,
                    Duration::from_secs(u64::from(app.health.timeout_seconds)),
                )
            });
        if back.is_err() {
            std::mem::forget(note);
        }
        return match back {
            Ok(()) => Err(Refusal(
                "move-rolled-back",
                format!(
                    "Moving {} to {target_pool} failed ({}); it is running again on {}.{notice}",
                    installed.name, failure.1, installed.pool
                ),
            )),
            Err(e) => Err(Refusal(
                "move-rollback-failed",
                format!(
                    "Moving {} to {target_pool} failed ({}), and restarting on {} failed too: {}. The original dataset {} was not removed.{notice}",
                    installed.name, failure.1, installed.pool, e.1, installed.dataset
                ),
            )),
        };
    }

    progress("app-cleanup");
    backup::Moving::end(apps, &installed);
    Ok(json!({
        "moved": id,
        "fromPool": installed.pool,
        "toPool": target_pool,
        "dataset": next.dataset,
    }))
}

/// `app-control`: `{id, action: start | stop | restart}`. `apps-web-ports`: `{open}`. Opens or
/// closes apps' plain web ports to the home network. Closed, each app is reached only through its
/// HTTPS name; every app's compose file is rendered again and running apps restart.
pub struct AppsWebPorts(pub Apps);

impl Provider for AppsWebPorts {
    fn name(&self) -> &'static str {
        "apps-web-ports"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let open = params["open"]
            .as_bool()
            .ok_or_else(|| Refusal("request-invalid", "open must be true or false".into()))?;
        let apps: Vec<String> = self.0.installed().into_iter().map(|(i, _)| i.id).collect();
        Ok(json!({ "open": open, "apps": apps }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let open = plan["open"]
                    .as_bool()
                    .ok_or_else(|| Refusal("plan-invalid", "open".into()))?;
                apps.set_plain_web_ports(open)?;
                progress("app-start");
                let mut failed = Vec::new();
                for (installed, app) in apps.installed() {
                    let template = std::fs::read(apps.dir(&installed.id).join("app.toml"))
                        .map_err(|e| Refusal("state-read-failed", e.to_string()))?;
                    let compose = render_for(&apps, &app, &installed)?;
                    apps.save(&installed, &template, &compose)?;
                    let services: Vec<String> = app.services.keys().cloned().collect();
                    let file = apps.compose_file(&installed.id);
                    if runtime::status(&installed.id, &file, &services) != runtime::Status::Stopped
                        && runtime::compose(
                            &installed.id,
                            &file,
                            &["up", "--detach", "--remove-orphans"],
                        )
                        .is_err()
                    {
                        failed.push(installed.id.clone());
                    }
                }
                sync_firewall(&apps);
                if failed.is_empty() {
                    Ok(json!({ "open": open }))
                } else {
                    Err(Refusal("app-runtime-failed", failed.join(", ")))
                }
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// For system updates: apps stop cleanly before the update and start again after the restart.
impl crate::update::AppControl for Apps {
    fn running(&self) -> Vec<String> {
        let installed = self.installed();
        if !installed.is_empty() && !runtime::answers() {
            tracing::warn!("Docker does not answer: updating without the state of the apps");
            return Vec::new();
        }
        installed
            .into_iter()
            .filter(|(installed, app)| {
                let services: Vec<String> = app.services.keys().cloned().collect();
                runtime::status(&installed.id, &self.compose_file(&installed.id), &services)
                    != runtime::Status::Stopped
            })
            .map(|(installed, _)| installed.id)
            .collect()
    }

    fn stop(&self, id: &str) -> bool {
        // A Docker that froze meanwhile would use up the whole stop limit for every app.
        runtime::answers() && runtime::compose(id, &self.compose_file(id), &["stop"]).is_ok()
    }
}

impl Apps {
    pub fn stop_app(&self, id: &str) -> bool {
        runtime::compose(id, &self.compose_file(id), &["stop"]).is_ok()
    }

    fn stop_for_owner(&self, id: &str) -> Result<String, Refusal> {
        let file = self.compose_file(id);
        std::fs::write(file.with_file_name(runtime::STOPPED), b"")
            .map_err(|e| Refusal("internal", e.to_string()))?;
        runtime::compose(id, &file, &["stop"])
    }

    pub fn forget_app(&self, id: &str) {
        backup::Moving::done(self, id);
        let _ = std::fs::remove_dir_all(self.dir(id));
        backup::forget(self, &format!("app:{id}"));
    }

    /// Reserve the whole dataset even if Docker uses a fresh subdirectory.
    pub fn docker_root() -> Option<String> {
        let path = Self::engine_path()?;
        if let Some((parent, id)) = path.rsplit_once("/engine-")
            && id.len() == 48
            && id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(parent.to_owned());
        }
        Some(path)
    }

    pub(crate) fn engine_path() -> Option<String> {
        let config: Value = serde_json::from_slice(&std::fs::read(DOCKER_CONFIG).ok()?).ok()?;
        config["data-root"].as_str().map(String::from)
    }

    /// Forgets Docker's storage after the pool holding it is gone; the next
    /// app sets it up again on its own pool.
    pub fn forget_docker_root() -> Result<(), Refusal> {
        let args = ["disable", "--now", "docker.service", "docker.socket"];
        run("docker-unavailable", "systemctl", &args)?;
        match std::fs::remove_file(DOCKER_CONFIG) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(Refusal("state-write-failed", e.to_string()))
            }
            _ => Ok(()),
        }
    }

    /// Whether an app is installed now, but not as the installation `was`.
    fn is_another(&self, id: &str, was: &str) -> bool {
        self.known(id) && self.installation(id).is_none_or(|now| now != was)
    }

    /// Removes the installation `was` of an app whose home was on a pool that is no longer used
    /// here. `docker` says that Docker's files, and so its containers, were there too.
    pub(crate) fn remove_from_gone(
        &self,
        id: &str,
        was: &str,
        docker: bool,
    ) -> Result<(), Refusal> {
        if self.is_another(id, was) {
            return Ok(());
        }
        // Without this file it was already taken down.
        if !docker && Self::docker_root().is_some() && self.compose_file(id).exists() {
            runtime::start_docker("60s")?;
            stop_and_forget_images(self, id)?;
        }
        forget_installation(self, id)
    }

    /// Stops an app that used a folder of a pool that is no longer used here. It stays installed.
    pub(crate) fn stop_for_gone(&self, id: &str, was: &str, docker: bool) -> Result<(), Refusal> {
        if !self.known(id) || self.is_another(id, was) {
            return Ok(());
        }
        if !docker && Self::docker_root().is_some() {
            runtime::start_docker("60s")?;
            return self.stop_for_owner(id).map(drop);
        }
        self.keep_stopped(id)
    }

    /// Leaves an app stopped until somebody starts it.
    pub(crate) fn keep_stopped(&self, id: &str) -> Result<(), Refusal> {
        std::fs::write(self.compose_file(id).with_file_name(runtime::STOPPED), b"")
            .map_err(|e| Refusal("state-write-failed", e.to_string()))
    }

    /// Gives Docker a place on the pool of one of the apps `ids`, and starts them there.
    pub(crate) fn start_without_docker_files(&self, ids: &[String]) -> Result<(), Refusal> {
        let ready = |id: &&String| !self.stopped(id);
        let apps: Vec<Installed> = (ids.iter().filter(ready))
            .filter_map(|id| Some(self.read(id)?.0))
            .collect();
        if Self::docker_root().is_none()
            && let Some(app) = (apps.iter()).find(|a| self.storage.require_open(&a.dataset).is_ok())
        {
            docker_storage(self, &app.pool)?;
        }
        for app in apps {
            resume::start_soon(app.id);
        }
        Ok(())
    }

    pub fn start(&self, id: &str) -> bool {
        self.read(id)
            .is_some_and(|(app, _)| self.storage.require_open(&app.dataset).is_ok())
            && runtime::compose(id, &self.compose_file(id), &["up", "--detach"]).is_ok()
    }
}

pub struct AppControl(pub Apps);

/// Whether people may reach the server from outside, or the home look up
/// names, through this app. Told by its images.
fn is_way_in(app: &App) -> bool {
    const PROGRAMS: &[&str] = &[
        "tailscale",
        "cloudflared",
        "netbird",
        "zerotier",
        "wireguard",
        "wg-easy",
        "openvpn",
        "headscale",
        "nebula",
        "twingate",
        "pangolin",
        "newt",
        "ngrok",
        "frpc",
        "rathole",
        "traefik",
        "caddy",
        "nginx-proxy-manager",
        "swag",
        "haproxy",
        "pihole",
        "adguardhome",
    ];
    app.services.values().any(|service| {
        let image = service.image.split('@').next().unwrap_or_default();
        PROGRAMS.iter().any(|program| image.contains(program))
    })
}

/// Whether an app of this kind goes out through this app's network, which even
/// a restart cuts off.
fn carries_way_in(id: &str, apps: &[(Installed, App)]) -> bool {
    apps.iter().any(|(installed, app)| {
        let advanced = installed.effective_advanced();
        advanced.network_mode == Some(NetworkModeOverride::VpnContainer)
            && advanced.vpn_app.as_deref() == Some(id)
            && is_way_in(app)
    })
}

impl Provider for AppControl {
    fn name(&self) -> &'static str {
        "app-control"
    }

    fn plan(&self, params: &Value) -> Result<Value, Refusal> {
        let id = param_str(params, "id")?;
        let action = param_str(params, "action")?;
        if !["start", "stop", "restart"].contains(&action) {
            return Err(Refusal(
                "request-invalid",
                "action is start, stop or restart".into(),
            ));
        }
        let (installed, app) = self
            .0
            .read(id)
            .ok_or_else(|| Refusal("not-found", format!("{id} is not installed")))?;
        let mut plan = json!({ "id": id, "name": installed.name, "action": action });
        if action == "stop" && is_way_in(&app)
            || action != "start" && carries_way_in(id, &self.0.installed())
        {
            plan["wayIn"] = json!(true);
        }
        Ok(plan)
    }

    fn run(&self, plan: Value, _progress: ProgressFn) -> RunFuture {
        let apps = self.0.clone();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let id = param_str(&plan, "id")?.to_owned();
                let file = apps.compose_file(&id);
                if plan["action"] != "stop" {
                    let (mut installed, template) = apps
                        .read(&id)
                        .ok_or_else(|| Refusal("not-found", id.clone()))?;
                    apps.ensure_empty_dataset(&mut installed, &template)?;
                    apps.require_data(&installed)?;
                    if !crate::storage::mounted_exactly(
                        &apps.storage,
                        &installed.dataset,
                        &installed.data_path,
                    ) {
                        return Err(Refusal(
                            "app-storage",
                            "App storage is unavailable or paused".into(),
                        ));
                    }
                    docker_storage(&apps, &installed.pool)?;
                    runtime::ensure_docker()?;
                    backup::settle(&apps, &format!("app:{id}"))
                        .map_err(|e| Refusal("app-storage", e.to_string()))?;
                }
                if plan["action"] != "stop" {
                    let _ = std::fs::remove_file(file.with_file_name(CHECKING));
                }
                match param_str(&plan, "action")? {
                    "start" => runtime::compose(&id, &file, &["up", "--detach"])?,
                    "stop" => apps.stop_for_owner(&id)?,
                    "restart" => runtime::compose(&id, &file, &["restart"])?,
                    other => return Err(Refusal("plan-invalid", other.into())),
                };
                Ok(json!({ "id": id, "action": plan["action"] }))
            })
            .await
            .map_err(|e| Refusal("internal", e.to_string()))?
        })
    }
}

/// Apps keep their data on a ZFS or btrfs pool, which can snapshot it before
/// every update; an array's disks cannot.
fn array_refusal() -> Refusal {
    Refusal(
        "pool-unsupported",
        "apps need a ZFS or btrfs pool, which keeps a snapshot of their data before every update"
            .into(),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_update_only_forgets_images_nothing_else_names() {
        let compose = |images: &[&str]| {
            let named = images.iter().enumerate();
            json!({"services": named.map(|(i, image)| (i.to_string(), json!({"image": image})))
                .collect::<serde_json::Map<_, _>>()})
        };
        let old = compose(&[
            "example.org:5000/app:1@sha256:aa",
            "example.org/db:16@sha256:bb",
            "example.org/cache:7@sha256:cc",
        ]);
        let updated = compose(&[
            "example.org:5000/app:2@sha256:dd",
            "example.org/db:16@sha256:bb",
        ]);
        let other = compose(&["example.org/cache:latest@sha256:cc"]);
        assert_eq!(
            replaced_images(&old, &[updated, other]),
            BTreeSet::from(["example.org:5000/app@sha256:aa".to_owned()])
        );
    }

    #[test]
    fn apps_that_carry_the_way_in_are_known() {
        let app = |id: &str| {
            let dir =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../enzimos-server-apps/tests/apps");
            let text = std::fs::read_to_string(dir.join(format!("{id}.toml"))).unwrap();
            toml::from_str::<App>(&text).unwrap()
        };
        assert!(is_way_in(&app("tailscale")) && is_way_in(&app("cloudflared")));
        assert!(is_way_in(&app("pihole")) && is_way_in(&app("adguard-home")));
        assert!(!is_way_in(&app("immich")) && !is_way_in(&app("gluetun")));
        let through = |id: &str, vpn: &str| {
            let installed = json!({"id": id, "name": id, "version": "1", "sha256": "",
                "pool": "", "dataset": "", "dataPath": "", "storage": {}, "shares": {},
                "gpu": false, "webPort": null, "secrets": {},
                "advanced": {"networkMode": "vpn-container", "vpnApp": vpn}});
            [(serde_json::from_value(installed).unwrap(), app(id))]
        };
        assert!(carries_way_in(
            "gluetun",
            &through("cloudflared", "gluetun")
        ));
        assert!(!carries_way_in("other", &through("cloudflared", "gluetun")));
        assert!(!carries_way_in("gluetun", &through("immich", "gluetun")));
    }

    #[test]
    fn first_password_uses_only_the_login_secret() {
        let mut app: Installed = serde_json::from_value(json!({
            "id": "broker", "name": "Broker", "version": "1", "sha256": "",
            "pool": "", "dataset": "", "dataPath": "", "storage": {}, "shares": {},
            "gpu": false, "webPort": null, "secrets": {"server_password": "server-value"}
        }))
        .unwrap();
        assert_eq!(app.first_password(), None);
        app.secrets.insert("admin".into(), "login-value".into());
        assert_eq!(app.first_password(), Some("login-value"));
        assert!(!without_secrets(&app, "login-value").contains("login-value"));
        app.id = "kopia".into();
        assert_eq!(app.first_password(), Some("server-value"));
    }

    #[test]
    fn a_clean_log_has_no_known_secrets() {
        let installed = serde_json::from_value(json!({"id": "a", "name": "A", "version": "1",
            "sha256": "", "pool": "", "dataset": "", "dataPath": "", "storage": {}, "shares": {},
            "gpu": false, "webPort": null, "secrets": {"db": "made-up-value"},
            "advanced": {"env": {"ADMIN_PASSWORD": "a\"bc", "MODE": "true", "GREETING": "made up"},
                "command": ["app", "--db=made-up-1", "--password", "sh0rt"],
                "extraArgs": ["sh -c 'app --token t0ken'"]}}))
        .unwrap();
        let log = "app | opening made-up-value\napp | {\"got\":\"a\\\"bc\"} is true\n";
        assert_eq!(
            without_secrets(&installed, log),
            "app | opening [REDACTED]\napp | {\"got\":\"[REDACTED]\"} is true\n"
        );
        let started = without_secrets(&installed, "app --db made-up-1 --password sh0rt t0ken\n");
        assert_eq!(
            started,
            "app --db [REDACTED] --password [REDACTED] [REDACTED]\n"
        );
        let log = "a  | 2026-01-01T00:00:02Z x\nb  | 2026-01-01T00:00:01Z y\n";
        assert!(by_time(log).starts_with("b "));
    }

    use super::*;

    #[test]
    fn install_review_ignores_catalogue_copy_but_binds_service_settings() {
        use crate::operation::{State, Store};
        use enzimos_server_apps::catalogue as index;

        let original = include_str!("../../../enzimos-server-apps/tests/apps/immich.toml");
        let first = include_str!("../../../enzimos-server-apps/tests/apps/gotify.toml");
        let catalogue = |sequence, second: &str| {
            let entries =
                [first, second].map(|text| index::entry(text.as_bytes(), None, vec![]).unwrap().1);
            index::Catalogue::read(&index::publish(sequence, entries.into()).unwrap()).unwrap()
        };
        let before = catalogue(1, original);
        for (replacement, allowed) in [
            (original.replace("Backs up photos", "Keeps photos"), true),
            (
                original.replacen("sha256:fc880c1b", "sha256:1c880c1b", 1),
                false,
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut queue = Store::open(dir.path(), 0).unwrap();
            let [one, two] = [first, original].map(|text| {
                let app = enzimos_server_apps::parse(text).unwrap();
                let sha = &before.get(&app.id).unwrap().template.sha256;
                let id = &sha[..32];
                let plan = json!({"id":app.id,"sha256":sha,"installDigest":install_digest(&app)});
                let review = queue.plan(id, "app-install", "anna", plan, 1).unwrap();
                queue.submit(id, &review.plan_sha256, 2).unwrap()
            });
            queue.start(&one.id, 3).unwrap();
            queue.finish(&one.id, Ok(json!({})), 4).unwrap();

            let after = catalogue(2, &replacement);
            let entry = after.get("immich").unwrap();
            let app = index::verify(entry, replacement.as_bytes()).unwrap();
            let plan = queue.start(&two.id, 5).unwrap().plan;
            let sha = &entry.template.sha256;
            let legacy = json!({"sha256":plan["sha256"]});
            assert!(check_install_definition(&legacy, &app, sha).is_err());
            let result = check_install_definition(&plan, &app, sha).map(|_| json!({}));
            let record = queue.finish(&two.id, result, 6).unwrap();
            if allowed {
                assert_eq!(record.state, State::Completed);
            } else {
                assert_eq!(record.error.as_deref(), Some("plan-stale"));
                assert_eq!(
                    record.result["detail"],
                    "The app changed. Review the installation again."
                );
            }
        }
    }

    #[test]
    fn lifecycle_guards_track_installation_and_external_changes() {
        assert_eq!(
            guard_script(&[]),
            "add table inet enzimos-server-apps\ndelete table inet enzimos-server-apps\n"
        );
        let script = guard_script(&[8123, 8971]);
        assert!(script.contains("tcp dport { 8123, 8971 } drop"));
        let lo = script.find("iifname \"lo\" accept").unwrap();
        let bridges = script.find("iifname \"br-*\" accept").unwrap();
        assert!(lo < script.find("drop").unwrap() && bridges < script.find("drop").unwrap());
        assert!(script.contains("policy accept"));
        {
            let id = "test-installing-app";
            assert!(!is_installing(id));
            {
                let _guard = InstallGuard::new(id);
                assert!(is_installing(id));
            }
            assert!(!is_installing(id));
        }
    }

    #[test]
    fn restore_rechecks_credentials_resources_and_overrides() {
        let app = enzimos_server_apps::parse(include_str!(
            "../../../enzimos-server-apps/tests/apps/immich.toml"
        ))
        .unwrap();
        let mut backed: Installed = serde_json::from_value(json!({
            "id":"immich","name":"Immich","version":"1","sha256":"","pool":"tank",
            "dataset":"tank/app-immich","dataPath":"","storage":{},"shares":{},
            "gpu":false,"secrets":{},"envOverrides":{"DB_PASSWORD":"override"}
        }))
        .unwrap();
        assert!(check_restored_overrides(&app, &backed, &[]).is_err());
        backed.env_overrides.clear();
        backed.memory_mb = Some(65_537);
        assert!(check_restored_overrides(&app, &backed, &[]).is_err());
        backed.memory_mb = Some(65_536);
        assert!(check_restored_overrides(&app, &backed, &[]).is_ok());
        malicious_backup_restore_advanced_overrides_are_rejected();
    }

    #[tokio::test]
    async fn removal_refuses_an_app_installed_again_since_the_plan() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().to_owned(),
            storage: StateFiles::new(dir.path().join("durable"), dir.path().join("runtime")),
        };
        let installed: Installed = serde_json::from_value(json!({
            "id":"immich","name":"Immich","version":"1","sha256":"","pool":"tank",
            "dataset":"tank/app-immich","dataPath":"","storage":{},"shares":{},
            "gpu":false,"secrets":{}
        }))
        .unwrap();
        let template = include_bytes!("../../../enzimos-server-apps/tests/apps/immich.toml");
        apps.save(&installed, template, &json!({})).unwrap();
        let remove = AppRemove(apps.clone());
        let plan = remove
            .plan(&json!({"id":"immich","keepData":false}))
            .unwrap();
        std::fs::rename(apps.dir("immich"), dir.path().join("earlier")).unwrap();
        apps.save(&installed, template, &json!({})).unwrap();
        let refusal = remove
            .run(plan, std::sync::Arc::new(|_| {}))
            .await
            .unwrap_err();
        assert_eq!(refusal.0, "plan-stale");
        assert!(apps.dir("immich").exists());
    }

    #[test]
    fn reinstall_respects_retained_data_and_directory_identity() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().to_owned(),
            storage: StateFiles::new(dir.path().join("durable"), dir.path().join("runtime")),
        };
        let data = dir.path().join("data");
        let record = |dataset| apps.kept_record(dataset, data.to_str().unwrap()).unwrap();
        std::fs::create_dir(&data).unwrap();
        let first = record("tank/app-notes");
        std::fs::write(data.join("notes"), "hello").unwrap();
        assert_eq!(first, record("tank/app-notes"));
        assert_ne!(first, record("other/app-notes"));
        std::fs::rename(&data, dir.path().join("old")).unwrap();
        std::fs::create_dir(&data).unwrap();
        assert_ne!(first, record("tank/app-notes"));
        {
            assert_eq!(
                install_step_ids(false, "reuse"),
                vec!["app-dataset", "app-pull", "app-start", "app-health"]
            );
            assert_eq!(
                install_step_ids(true, "reuse"),
                vec!["app-reuse-data", "app-pull", "app-start", "app-health"]
            );
            assert_eq!(
                install_step_ids(true, "fresh"),
                vec![
                    "app-reset-data",
                    "app-dataset",
                    "app-pull",
                    "app-start",
                    "app-health"
                ]
            );
            assert_eq!(parse_existing_data_mode(&json!({})), "reuse");
            assert_eq!(
                parse_existing_data_mode(&json!({"existingData": "fresh"})),
                "fresh"
            );
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let old = dir.path().join("containers");
            std::fs::write(&old, "old").unwrap();
            let first = super::fresh_engine(dir.path()).unwrap();
            let next = super::fresh_engine(dir.path()).unwrap();
            assert_ne!(first, next);
            assert!(next.read_dir().unwrap().next().is_none());
            assert_eq!(std::fs::read(old).unwrap(), b"old");
        }
    }

    #[test]
    fn published_addresses_follow_installed_ports_and_routes() {
        assert_eq!(choose_port(8096, &[]), 8096);
        assert_eq!(choose_port(8096, &[8096]), 30000);
        assert_eq!(choose_port(443, &[]), 30000);
        assert_eq!(choose_port(8096, &[8096, 30000]), 30001);
        {
            assert_eq!(
                url_for("demo1", "paperless-ngx", "/"),
                "https://demo1-paperless-ngx.local"
            );
            assert_eq!(
                url_for("demo1", "jellyfin", "/web/"),
                "https://demo1-jellyfin.local/web/"
            );
            assert_eq!(plain_url_for("demo1", 8000, "/"), "http://demo1.local:8000");
            let template = include_str!("../../../enzimos-server-apps/tests/apps/gitea.toml");
            let mut app = enzimos_server_apps::parse(template).unwrap();
            assert!(plain_url(&app, Some(3000)).is_some());
            app.id = "vaultwarden".into();
            assert_eq!(plain_url(&app, Some(3000)), None);
        }
        name_refresh_reads_only_installed_routes();
    }

    #[test]
    fn catalogue_bindings_survive_withdrawn_templates() {
        let path = format!(
            "{}/../enzimos-server-apps/tests/apps/gitea.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let template = std::fs::read_to_string(path).unwrap();
        let saved = |template: &str| {
            json!({"template": template, "installed": {
                "id":"gitea","name":"Gitea","version":"1","catalogue":5,"pool":"tank",
                "sha256":enzimos_server_apps::catalogue::sha256_hex(template.as_bytes()),
                "dataset":"","dataPath":"","storage":{},"shares":{},"gpu":false,"webPort":null,"secrets":{}}})
        };
        let good = saved(&template);
        let backed = crate::config_backup::backed_app(&good).unwrap();
        let held = |sequence| Catalogue {
            sequence,
            ..Catalogue::default()
        };
        let refusal = |saved: &Value, held: Catalogue| {
            let found = Definition::withdrawn(&backed, saved, &held);
            found.map(|d| d.app.id).map_err(|e| e.0)
        };
        assert_eq!(refusal(&good, held(6)), Ok("gitea".into()));
        assert_eq!(refusal(&good, held(4)), Err("app-catalogue-older"));
        let listed = Catalogue {
            unavailable: vec!["gitea".into()],
            ..held(6)
        };
        assert_eq!(refusal(&good, listed), Err("catalogue-unavailable"));
        let mut old = good.clone();
        old["template"].take();
        assert_eq!(refusal(&old, held(6)), Err("app-withdrawn"));
        let mut changed = good.clone();
        changed["template"] = json!(format!("{template}\n"));
        assert_eq!(refusal(&changed, held(6)), Err("policy"));
        let greedy = template.replace(
            "[services.server]",
            "[services.server]\ncapabilities = [\"SYS_ADMIN\"]",
        );
        assert_ne!(greedy, template);
        let greedy = saved(&greedy);
        assert_eq!(refusal(&greedy, held(6)), Err("policy"));
        catalogue_bindings_survive_missing_export_and_template();
    }

    #[test]
    fn update_snapshot_names_and_pruning_are_scoped_to_the_app() {
        let name = snapshot_name("v2.4.1+build/1");
        assert!(name.starts_with("update-v2.4.1-build-1-"), "{name}");
        assert!(
            name.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-.".contains(c))
        );
        {
            let names = [
                "update-10.0-1700000005",
                "update-9.1-1700000001",
                "auto-daily-20261215T220000Z",
                "update-9.2-beta-1700000002",
                "update-mine",
                "update-my_archive-1700000000",
                "update--1700000000",
                "update-2026-12-24",
                "before-cleaning",
                "update-9.3-1700000004",
            ];
            let old = update_snapshots_to_remove(names.into_iter().map(String::from), 3);
            assert_eq!(old, ["update-9.1-1700000001"]);
        }
    }

    fn name_refresh_reads_only_installed_routes() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().to_owned(),
            storage: StateFiles::new(dir.path().join("durable"), dir.path().join("runtime")),
        };
        let record = apps.dir("uptime-kuma");
        std::fs::create_dir_all(&record).unwrap();
        std::fs::write(
            record.join("install.json"),
            json!({
                "id":"uptime-kuma","name":"Uptime Kuma","version":"2","sha256":"abc",
                "pool":"tank","dataset":"tank/app-uptime-kuma","dataPath":"/data",
                "storage":{},"shares":{},"gpu":false,"secrets":{},"webPort":3001
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            record.join("app.toml"),
            include_str!("../../../enzimos-server-apps/tests/apps/uptime-kuma.toml"),
        )
        .unwrap();
        let routes = AppsQuery(apps).run(&json!({"routesOnly":true})).unwrap();
        assert_eq!(
            routes,
            json!({"installed":[{
                "webUrl":url_for(&hostname(), "uptime-kuma", "/"),"webPort":3001
            }]})
        );
    }

    fn catalogue_bindings_survive_missing_export_and_template() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().to_owned(),
            storage: StateFiles::new(dir.path().join("durable"), dir.path().join("runtime")),
        };
        let record = apps.dir("photos").join("install.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(
            &record,
            json!({
                "id":"photos","name":"Photos","version":"1","sha256":"abc","pool":"fast",
                "dataset":"fast/app-photos","dataPath":"/data/fast/app-photos",
                "storage":{"library":"/data/tank/docs/images"},"shares":{"library":"pictures"},
                "gpu":false,"secrets":{}
            })
            .to_string(),
        )
        .unwrap();
        for change in [None, Some("/data/tank/other")] {
            assert_eq!(
                apps.check_bindings(Some(("pictures", change)), None)
                    .unwrap_err()
                    .0,
                "app-storage"
            );
        }
        apps.check_bindings(Some(("pictures", Some("/data/tank/docs/images"))), None)
            .unwrap();
        assert_eq!(
            apps.check_bindings(None, Some(Path::new("/data/tank/docs")))
                .unwrap_err()
                .0,
            "app-storage"
        );
        apps.check_bindings(None, Some(Path::new("/data/tank/doc")))
            .unwrap();
        std::fs::write(record, b"broken").unwrap();
        assert_eq!(
            apps.check_bindings(None, Some(Path::new("/data/tank/docs")))
                .unwrap_err()
                .0,
            "state-unreadable"
        );
    }

    #[test]
    fn app_share_binds_to_fast_mirror_folder() {
        let dir = tempfile::tempdir().unwrap();
        let storage = StateFiles::new(
            dir.path().join("durable.json"),
            dir.path().join("runtime.json"),
        );
        let fm_path = "/srv/smart-pools/sp1/folders/fast-recordings";
        storage
            .update_durable(|d| {
                d.pools.push(crate::storage::state::ManagedPool {
                    name: "tank".into(),
                    kind: PoolKind::Zfs,
                    layout: enzimos_server_protocol::PoolLayout::Single,
                    disks: vec!["wwn-test".into()],
                    uuid: String::new(),
                    datasets: vec!["tank".into()],
                    array: None,
                    encrypted: false,
                    tpm_auto_unlock: false,
                    pool_guid: String::new(),
                    luks_members: Vec::new(),
                });
                d.shares.push(crate::storage::state::ShareConfig {
                    name: "fast-recordings".into(),
                    path: fm_path.into(),
                    source: "sp1/fast-recordings".into(),
                    read_only: false,
                    access: vec![],
                    groups: vec![],
                    nfs: None,
                    time_machine: None,
                    previous_versions: None,
                    recycle_days: 0,
                    guest: None,
                    folder: false,
                });
                Ok(())
            })
            .unwrap();
        let apps = Apps {
            state: dir.path().join("apps"),
            storage: storage.clone(),
        };
        let frigate_toml = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../enzimos-server-apps/tests/apps/frigate.toml"),
        )
        .unwrap();
        let frigate = enzimos_server_apps::parse(&frigate_toml).unwrap();
        let choices = BTreeMap::from([("recordings".into(), "fast-recordings".into())]);
        let placement =
            place(&apps, &frigate, "tank", &choices, &[]).expect("bind FastMirror share");
        assert_eq!(placement.storage["recordings"], fm_path);
        assert_eq!(placement.shares["recordings"], "fast-recordings");

        let compose = render(
            &frigate,
            &Install {
                project: "enzimos-app-frigate".into(),
                time_zone: "UTC".into(),
                web_url: "https://demo1-frigate.local".into(),
                uid: 20100,
                gid: 961,
                storage: placement.storage.clone(),
                secrets: BTreeMap::new(),
                gpu: None,
                coral: Vec::new(),
                lan: None,
                web_port: Some(5000),
                ai_url: String::new(),
                ai_token: String::new(),
                web_loopback: true,
                ..Install::default()
            },
        )
        .unwrap();
        let allowed: Vec<String> = placement
            .storage
            .values()
            .cloned()
            .chain([placement.data_path.clone()])
            .collect();
        assert!(policy::check_rendered(&frigate, &compose, &allowed).is_empty());

        storage
            .update_durable(|d| {
                d.shares[0].read_only = true;
                Ok(())
            })
            .unwrap();
        let err = place(&apps, &frigate, "tank", &choices, &[])
            .err()
            .expect("read-only FastMirror share refused for rw app");
        assert_eq!(err.0, "read-only");
    }

    #[test]
    fn optional_hardware_defaults_off_and_coral_detection_matches_known_nodes() {
        assert!(!resolve_optional_hardware(GpuUse::Optional, false, true));
        assert!(resolve_optional_hardware(GpuUse::Optional, true, true));
        assert!(!resolve_optional_hardware(GpuUse::Optional, true, false));
        assert!(!resolve_optional_hardware(GpuUse::None, true, true));
        assert!(resolve_optional_hardware(GpuUse::Required, false, true));

        let dir = tempfile::tempdir().unwrap();
        let dev = dir.path().join("dev");
        let usb = dir.path().join("usb");
        std::fs::create_dir_all(dev.join("bus/usb/001")).unwrap();
        std::fs::write(dev.join("apex_0"), b"").unwrap();
        std::fs::write(dev.join("bus/usb/001/004"), b"").unwrap();
        let coral_sys = usb.join("1-4");
        std::fs::create_dir_all(&coral_sys).unwrap();
        std::fs::write(coral_sys.join("idVendor"), "18d1\n").unwrap();
        std::fs::write(coral_sys.join("idProduct"), "9302\n").unwrap();
        std::fs::write(coral_sys.join("busnum"), "1\n").unwrap();
        std::fs::write(coral_sys.join("devnum"), "4\n").unwrap();
        let other_sys = usb.join("1-5");
        std::fs::create_dir_all(&other_sys).unwrap();
        std::fs::write(other_sys.join("idVendor"), "dead\n").unwrap();
        std::fs::write(other_sys.join("idProduct"), "beef\n").unwrap();
        std::fs::write(other_sys.join("busnum"), "1\n").unwrap();
        std::fs::write(other_sys.join("devnum"), "5\n").unwrap();
        assert_eq!(
            detect_coral_in(&dev, &usb),
            vec!["/dev/apex_0", "/dev/bus/usb/001/004"]
        );

        let dup = custom::ensure_catalogue_lan(
            "home-assistant",
            "server",
            "192.168.1.55",
            &["192.168.1.55".into()],
            false,
        );
        assert_eq!(dup.unwrap_err().0, "network-invalid");
    }

    #[test]
    fn copy_app_data_preserves_nested_files_dotfiles_and_empty_dirs() {
        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        std::fs::create_dir_all(src.join("db/sub")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join(".hidden"), b"secret").unwrap();
        std::fs::write(src.join("db/sub/data.bin"), b"hello-world").unwrap();
        std::os::unix::fs::symlink("data.bin", src.join("db/sub/link")).unwrap();

        copy_app_data(src.to_str().unwrap(), dst.to_str().unwrap(), None).unwrap();
        assert_eq!(std::fs::read(dst.join(".hidden")).unwrap(), b"secret");
        assert_eq!(
            std::fs::read(dst.join("db/sub/data.bin")).unwrap(),
            b"hello-world"
        );
        assert!(
            dst.join("db/sub/link")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );

        std::fs::write(dst.join(".hidden"), b"broken").unwrap();
        assert!(
            verify_app_copy(
                &format!("{}/.", src.display()),
                &format!("{}/", dst.display()),
            )
            .is_err()
        );

        let empty_src = root.path().join("empty_src");
        let empty_dst = root.path().join("empty_dst");
        std::fs::create_dir_all(&empty_src).unwrap();
        std::fs::create_dir_all(&empty_dst).unwrap();
        copy_app_data(
            empty_src.to_str().unwrap(),
            empty_dst.to_str().unwrap(),
            None,
        )
        .unwrap();
    }

    #[tokio::test]
    async fn update_policy_and_move_plan_validation() {
        use crate::storage::state::ManagedPool;
        use enzimos_server_protocol::PoolLayout;

        let dir = tempfile::tempdir().unwrap();
        let storage = StateFiles::new(
            dir.path().join("durable.json"),
            dir.path().join("runtime.json"),
        );
        let pool =
            |name: &str, kind: PoolKind, layout: PoolLayout, datasets: Vec<String>| ManagedPool {
                name: name.into(),
                kind,
                layout,
                disks: vec!["wwn-test".into()],
                uuid: String::new(),
                datasets,
                array: None,
                encrypted: false,
                tpm_auto_unlock: false,
                pool_guid: String::new(),
                luks_members: Vec::new(),
            };
        let mut disk = pool("photos", PoolKind::Btrfs, PoolLayout::Single, vec![]);
        disk.uuid = "first".into();
        let choice = app_pool_id(&disk).unwrap();
        disk.name = "renamed".into();
        assert_eq!(app_pool_id(&disk).unwrap(), choice);
        disk.name = "photos".into();
        disk.uuid = "replacement".into();
        assert_ne!(app_pool_id(&disk).unwrap(), choice);

        storage
            .update_durable(|d| {
                d.pools.push(pool(
                    "tank",
                    PoolKind::Zfs,
                    PoolLayout::Mirror,
                    vec!["tank/app-uptime-kuma".into()],
                ));
                d.pools
                    .push(pool("nvme", PoolKind::Btrfs, PoolLayout::Single, vec![]));
                d.pools
                    .push(pool("arr", PoolKind::Array, PoolLayout::Single, vec![]));
                Ok(())
            })
            .unwrap();
        let apps = Apps {
            state: dir.path().join("apps"),
            storage,
        };
        let toml_bytes = include_bytes!("../../../enzimos-server-apps/tests/apps/uptime-kuma.toml");
        let app = enzimos_server_apps::parse(std::str::from_utf8(toml_bytes).unwrap()).unwrap();
        let installed = Installed {
            id: "uptime-kuma".into(),
            name: app.name.clone(),
            version: app.version.clone(),
            sha256: "abc".into(),
            catalogue: 1,
            pool: "tank".into(),
            dataset: "tank/app-uptime-kuma".into(),
            data_path: format!("{POOL_ROOT}/tank/app-uptime-kuma"),
            storage: BTreeMap::from([(
                "data".into(),
                format!("{POOL_ROOT}/tank/app-uptime-kuma/data"),
            )]),
            shares: BTreeMap::new(),
            gpu: false,
            coral: false,
            lan_address: None,
            lan_network: None,
            web_port: Some(3001),
            secrets: BTreeMap::new(),
            password_added: false,
            env_overrides: BTreeMap::new(),
            memory_mb: None,
            update_policy: AppUpdatePolicy::Off,
            advanced: AdvancedConfig::default(),
            backup_id: None,
        };
        apps.save(&installed, toml_bytes, &json!({})).unwrap();

        let policy_op = AppUpdatePolicySet(apps.clone());
        assert_eq!(
            policy_op
                .plan(&json!({ "id": "uptime-kuma", "policy": "bad" }))
                .unwrap_err()
                .0,
            "request-invalid"
        );
        let plan = policy_op
            .plan(&json!({ "id": "uptime-kuma", "policy": "auto" }))
            .unwrap();
        policy_op
            .run(plan, std::sync::Arc::new(|_| {}))
            .await
            .expect("policy saved");
        assert_eq!(
            apps.read("uptime-kuma").unwrap().0.update_policy,
            AppUpdatePolicy::Auto
        );

        let move_op = AppMove(apps.clone());
        assert_eq!(
            move_op
                .plan(&json!({ "id": "uptime-kuma", "pool": "tank" }))
                .unwrap_err()
                .0,
            "unchanged"
        );
        assert_eq!(
            move_op
                .plan(&json!({ "id": "uptime-kuma", "pool": "arr" }))
                .unwrap_err()
                .0,
            "pool-unsupported"
        );
        let move_plan = move_op
            .plan(&json!({ "id": "uptime-kuma", "pool": "nvme" }))
            .unwrap();
        assert_eq!(move_plan["fromPool"], "tank");
        assert_eq!(move_plan["toPool"], "nvme");
        assert_eq!(move_plan["toDataset"], "nvme/app-uptime-kuma");
        assert_eq!(move_plan["downtimeNotice"], true);
        assert_eq!(move_plan["protectionWarning"], "unprotected");
        // The earlier copy is on a pool that is away.
        let mut old = installed.clone();
        (old.pool, old.dataset) = ("nvme".into(), "nvme/app-uptime-kuma".into());
        backup::Moving::note(&apps, &old, &installed, "", "").unwrap();
        let again = move_op.plan(&json!({ "id": "uptime-kuma", "pool": "nvme" }));
        assert!(again.unwrap_err().1.contains("a copy on nvme"));
        backup::Moving::forget(&apps, "uptime-kuma").unwrap();
        assert_eq!(
            move_protection_warning(Some(PoolLayout::Raidz2), Some(PoolLayout::Mirror)),
            Some("less-protected")
        );
        assert_eq!(
            move_protection_warning(Some(PoolLayout::Mirror), Some(PoolLayout::Mirror)),
            None
        );
        assert_eq!(required_move_bytes(0), 64 * 1024 * 1024);
        assert_eq!(required_move_bytes(1000 * 1024 * 1024), 1100 * 1024 * 1024);
    }

    #[test]
    fn share_mounts_require_safe_names_and_paths() {
        let dir = tempfile::tempdir().unwrap();
        let share_root = dir.path().join("movies");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&share_root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(share_root.join("real")).unwrap();
        std::os::unix::fs::symlink(&outside, share_root.join("escape")).unwrap();

        let storage = StateFiles::new(
            dir.path().join("durable.json"),
            dir.path().join("runtime.json"),
        );
        storage
            .update_durable(|s| {
                s.shares.push(crate::storage::state::ShareConfig {
                    name: "movies".into(),
                    path: share_root.to_string_lossy().into_owned(),
                    source: "tank/movies".into(),
                    read_only: false,
                    access: Vec::new(),
                    groups: vec![],
                    nfs: None,
                    time_machine: None,
                    previous_versions: None,
                    recycle_days: 0,
                    guest: None,
                    folder: false,
                });
                Ok(())
            })
            .unwrap();
        let apps = Apps {
            state: dir.path().join("apps"),
            storage,
        };

        let ok_mount = ExtraMount {
            source_kind: MountSourceKind::Share,
            source: "movies".into(),
            subpath: Some("real".into()),
            target: "/real".into(),
            read_only: true,
        };
        assert!(resolve_extra_mounts(&apps, &[ok_mount], &[], None, false).is_ok());

        for ro in [true, false] {
            let sym_mount = ExtraMount {
                source_kind: MountSourceKind::Share,
                source: "movies".into(),
                subpath: Some("escape".into()),
                target: "/escape".into(),
                read_only: ro,
            };
            let err = resolve_extra_mounts(&apps, &[sym_mount], &[], None, !ro).unwrap_err();
            assert_eq!(err.0, "policy", "ro={ro} err={err:?}");
        }
        {
            let dir = tempfile::tempdir().unwrap();
            let storage = StateFiles::new(
                dir.path().join("durable.json"),
                dir.path().join("runtime.json"),
            );
            let apps = Apps {
                state: dir.path().join("apps"),
                storage,
            };
            for bad in ["app-immich", "docker", "etc", "custom-evil"] {
                assert!(parse_create_shares(&json!({ "createShares": [bad] })).is_err());
                assert!(ensure_media_share(&apps, "tank", bad).is_err());
            }
            assert!(
                parse_create_shares(&json!({ "createShares": ["downloads", "movies"] })).is_ok()
            );
        }
    }

    #[test]
    fn updates_compare_pinned_versions_and_catalogues() {
        let (app, entry) = enzimos_server_apps::catalogue::entry(
            include_bytes!("../../../enzimos-server-apps/tests/apps/uptime-kuma.toml"),
            None,
            vec![],
        )
        .unwrap();
        let entry = |sequence, version: &str| Entry {
            sequence,
            version: version.into(),
            ..entry.clone()
        };
        let installed = |catalogue| {
            serde_json::from_value::<Installed>(json!({
                "id": app.id, "name": app.name, "version": "3.10.0", "sha256": "abc",
                "catalogue": catalogue, "pool": "tank", "dataset": "", "dataPath": "",
                "storage": {}, "shares": {}, "gpu": false, "webPort": null, "secrets": {},
            }))
            .unwrap()
        };
        let known = installed(6);
        assert!(known.updated_by(&entry(7, "3.9")));
        assert!(!known.updated_by(&entry(5, "4.0")));
        assert!(known.ahead_of(&entry(5, "3.9")));
        assert!(!known.ahead_of(&entry(5, "3.10.0")));
        let unknown = installed(0);
        assert!(unknown.updated_by(&entry(7, "v3.11")));
        assert!(!unknown.updated_by(&entry(7, "3.9")));
        assert!(!unknown.updated_by(&entry(7, "latest")));
        assert!(unknown.ahead_of(&entry(7, "3.9")));
        {
            let mut adv = AdvancedConfig {
                image: Some("ghcr.io/org/app:1.2".into()),
                ..Default::default()
            };
            let pinned = format!("ghcr.io/org/app:1.2@sha256:{}", "a".repeat(64));
            pin_image(&mut adv, |_| Ok(format!("sha256:{}", "a".repeat(64)))).unwrap();
            assert_eq!(adv.image.as_deref(), Some(pinned.as_str()));
            assert!(policy::pinned_image(&pinned));
            pin_image(&mut adv, |_| Err("must not look again".into())).unwrap();
        }
    }

    fn malicious_backup_restore_advanced_overrides_are_rejected() {
        let radarr = enzimos_server_apps::parse(include_str!(
            "../../../enzimos-server-apps/tests/apps/radarr.toml"
        ))
        .unwrap();
        let mk = |advanced: AdvancedConfig| Installed {
            id: "radarr".into(),
            name: "Radarr".into(),
            version: "1".into(),
            sha256: "abc".into(),
            catalogue: 1,
            pool: "tank".into(),
            dataset: "tank/app-radarr".into(),
            data_path: "/srv/pools/tank/app-radarr".into(),
            storage: BTreeMap::new(),
            shares: BTreeMap::new(),
            gpu: false,
            coral: false,
            lan_address: None,
            lan_network: None,
            web_port: Some(7878),
            secrets: BTreeMap::new(),
            password_added: false,
            env_overrides: BTreeMap::new(),
            memory_mb: None,
            update_policy: AppUpdatePolicy::Off,
            advanced,
            backup_id: None,
        };

        assert!(
            check_restored_overrides(
                &radarr,
                &mk(AdvancedConfig {
                    uid: Some(0),
                    ..Default::default()
                }),
                &[]
            )
            .is_err()
        );
        assert!(
            check_restored_overrides(
                &radarr,
                &mk(AdvancedConfig {
                    extra_capabilities: vec!["SYS_ADMIN".into()],
                    ..Default::default()
                }),
                &[]
            )
            .is_err()
        );
        assert!(
            check_restored_overrides(
                &radarr,
                &mk(AdvancedConfig {
                    image: Some("docker.io/library/alpine:3.20".into()),
                    ..Default::default()
                }),
                &[]
            )
            .is_err()
        );
        assert!(
            check_restored_overrides(
                &radarr,
                &mk(AdvancedConfig {
                    extra_mounts: vec![ExtraMount {
                        source_kind: MountSourceKind::Share,
                        source: "movies".into(),
                        subpath: Some("${A:-..}".into()),
                        target: "/movies".into(),
                        read_only: true,
                    }],
                    ..Default::default()
                }),
                &[]
            )
            .is_err()
        );
    }

    #[test]
    fn staged_env_secrets_are_redacted_from_plans_and_consumed_once() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().join("apps"),
            storage: StateFiles::new(
                dir.path().join("durable.json"),
                dir.path().join("runtime.json"),
            ),
        };
        let env = BTreeMap::from([("VPN_PASS".into(), "super-secret-value".into())]);
        let token = stage_env_secrets(&apps, &env).unwrap().unwrap();
        let plan = json!({ "envToken": token });
        assert!(!plan.to_string().contains("super-secret-value"));
        let consumed = take_staged_env(&apps, &plan).unwrap();
        assert_eq!(consumed, env);
        assert!(take_staged_env(&apps, &plan).is_err());

        let token2 = stage_env_secrets(&apps, &env).unwrap().unwrap();
        let plan2 = json!({ "envToken": token2 });
        let staged_path2 = apps.state.join("staged-env").join(&token2);
        assert!(staged_path2.exists());
        discard_staged_env(&apps, &plan2);
        assert!(!staged_path2.exists());

        let token3 = stage_env_secrets(&apps, &env).unwrap().unwrap();
        let staged_path3 = apps.state.join("staged-env").join(&token3);
        assert!(staged_path3.exists());
        sweep_staged_env(&apps.state.join("staged-env"), Duration::ZERO);
        assert!(!staged_path3.exists());
    }

    #[test]
    fn a_change_that_starts_a_stopped_app_leaves_it_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().into(),
            storage: StateFiles::new(
                dir.path().join("durable.json"),
                dir.path().join("runtime.json"),
            ),
        };
        let marker = apps.dir("gotify").join(runtime::STOPPED);
        std::fs::create_dir_all(apps.dir("gotify")).unwrap();
        let plan = json!({ "id": "gotify" });
        let checking = marker.with_file_name(CHECKING);
        let start = || {
            assert_eq!(checking.exists(), marker.exists());
            let _ = std::fs::remove_file(&marker);
            Ok(Value::Null)
        };
        let _ = keep_stopped(&apps, &plan, start);
        assert!(!marker.exists());
        std::fs::write(&marker, "").unwrap();
        let _ = keep_stopped(&apps, &plan, start);
        assert!(marker.exists());
    }

    #[test]
    fn a_later_installation_is_not_removed_with_a_gone_pool() {
        let dir = tempfile::tempdir().unwrap();
        let apps = Apps {
            state: dir.path().into(),
            storage: StateFiles::new(dir.path().join("a.json"), dir.path().join("b.json")),
        };
        std::fs::create_dir_all(apps.dir("gotify")).unwrap();
        let was = apps.installation("gotify").unwrap();
        assert!(!apps.is_another("gotify", &was));
        std::fs::rename(apps.dir("gotify"), dir.path().join("old")).unwrap();
        assert!(!apps.is_another("gotify", &was));
        std::fs::create_dir_all(apps.dir("gotify")).unwrap();
        apps.stop_for_gone("gotify", &was, true).unwrap();
        apps.remove_from_gone("gotify", &was, true).unwrap();
        assert!(apps.known("gotify") && !apps.stopped("gotify"));
    }
}
