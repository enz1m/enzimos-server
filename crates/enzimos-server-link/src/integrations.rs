//! What a pairing changes on the desktop: the TLS files other programs use to
//! reach the server, the server's shares in Files, the server as an AI
//! provider, and notifications.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

use enzimos_server_protocol::DeviceFeature;
use serde_json::{Value, json};
use tokio::sync::Mutex;
use zbus::Variant;

use crate::Paired;

const MOUNT: &str = "dev.enzim.Mount1";
const MOUNT_PATH: &str = "/dev/enzim/Mount1";
const GATEWAY_UNIT: &str = "enzimos-ai-gateway.service";

/// The dashboard's address.
pub fn dashboard_url(paired: &Paired) -> String {
    let host = if paired.host.contains(':') {
        format!("[{}]", paired.host)
    } else {
        paired.host.clone()
    };
    if paired.port == crate::PORT {
        format!("https://{host}/")
    } else {
        format!("https://{host}:{}/", paired.port)
    }
}

pub fn open_url(url: &str) {
    if let Err(e) = std::process::Command::new("xdg-open").arg(url).spawn() {
        eprintln!("enzimos-server-link: cannot open {url}: {e}");
    }
}

/// The session's own folders and bus.
pub struct Integrations {
    /// `$XDG_RUNTIME_DIR/enzimos-server-link`: TLS files while the session runs.
    runtime: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME/enzimos/ai-providers.d`: the AI gateway's providers.
    providers: Option<PathBuf>,
    /// `$XDG_STATE_HOME/enzimos-server-link/locations.json`: the Files
    /// locations each server added.
    locations: Option<PathBuf>,
    session: Option<zbus::Connection>,
    /// Notification ids and the dashboard each opens.
    notifications: Mutex<HashMap<u32, String>>,
    /// Each server's shutdown this computer follows: its notification, the
    /// warning's generation and the countdown, until the countdown ends, the
    /// user keeps the computer on or the server calls it off.
    power_off: Mutex<HashMap<String, PendingPowerOff>>,
    generation: std::sync::atomic::AtomicU64,
    lock: Mutex<()>,
}

fn env_dir(var: &str, home_fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(home_fallback)))
}

impl Integrations {
    /// Nothing outside the service; for tests.
    pub fn none() -> Self {
        Self {
            runtime: None,
            providers: None,
            locations: None,
            session: None,
            notifications: Mutex::default(),
            power_off: Mutex::default(),
            generation: std::sync::atomic::AtomicU64::new(0),
            lock: Mutex::default(),
        }
    }

    /// The real session.
    pub fn session(session: zbus::Connection) -> Self {
        Self {
            runtime: std::env::var_os("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join("enzimos-server-link")),
            providers: env_dir("XDG_CONFIG_HOME", ".config")
                .map(|p| p.join("enzimos/ai-providers.d")),
            locations: env_dir("XDG_STATE_HOME", ".local/state")
                .map(|p| p.join("enzimos-server-link/locations.json")),
            session: Some(session),
            notifications: Mutex::default(),
            power_off: Mutex::default(),
            generation: std::sync::atomic::AtomicU64::new(0),
            lock: Mutex::default(),
        }
    }

    /// Brings every integration up to date with `paired`.
    /// Whether these integrations act on a real desktop session.
    pub fn desktop(&self) -> bool {
        self.session.is_some()
    }

    pub async fn apply(&self, id: &str, paired: &Paired) {
        let _guard = self.lock.lock().await;
        let files = self.tls_files(id, paired);
        let features = &paired.info.device.features;
        let ai = features.contains(&DeviceFeature::Ai) && files.is_some();
        self.provider(
            id,
            if ai {
                files.as_ref().map(|f| (paired, f))
            } else {
                None
            },
        )
        .await;
        if features.contains(&DeviceFeature::Files) {
            self.shares(id, paired).await;
        } else {
            self.remove_shares(id).await;
        }
    }

    /// Removes everything a server added.
    pub async fn withdraw(&self, id: &str) {
        let _guard = self.lock.lock().await;
        if let Some(dir) = &self.runtime {
            let _ = std::fs::remove_dir_all(dir.join(id));
        }
        self.provider(id, None).await;
        self.remove_shares(id).await;
        self.remove_vpn(id).await;
    }

    fn vpn_record(&self, id: &str) -> Option<PathBuf> {
        self.locations
            .as_ref()
            .map(|l| l.with_file_name(format!("{}.json", vpn_interface(id))))
    }

    async fn remove_vpn(&self, id: &str) {
        let Some(file) = self.vpn_record(id) else {
            return;
        };
        if let Ok(data) = std::fs::read(&file)
            && let Ok((uuid, _)) = serde_json::from_slice::<(String, String)>(&data)
            && owned_profile(&uuid, id).await
            && !nmcli(&["connection", "delete", "uuid", &uuid]).await
        {
            return;
        }
        let _ = std::fs::remove_file(file);
    }

    pub async fn refresh_vpn(&self, id: &str, paired: &mut Paired) {
        use sha2::{Digest, Sha256};
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let _guard = self.lock.lock().await;
        if self.session.is_none() {
            return;
        }
        if !paired.info.vpn {
            self.remove_vpn(id).await;
            return;
        }
        let Some(record) = self.vpn_record(id) else {
            return;
        };
        let Some(dir) = self.runtime.as_ref().map(|r| r.join(id)) else {
            return;
        };
        let Ok(client) = paired.client() else { return };
        let public = paired
            .vpn_keys
            .as_ref()
            .map(|k| k.0.as_str())
            .unwrap_or_default();
        let reply: Value = match client
            .json(
                "POST",
                "/api/v1/device/vpn",
                Some(&json!({"publicKey":public})),
            )
            .await
        {
            Ok(v) => v,
            Err(crate::Error::Refused { code, .. })
                if code == "vpn-revoked" || code == "vpn-off" =>
            {
                self.remove_vpn(id).await;
                return;
            }
            Err(_) => return,
        };
        let Some(config) = reply["config"].as_str() else {
            return;
        };
        let Some(key) = reply["peer"]["publicKey"].as_str() else {
            return;
        };
        if paired.vpn_keys.is_none() {
            let Some(secret) = config.lines().find_map(|l| l.strip_prefix("PrivateKey = ")) else {
                return;
            };
            if secret.len() != 44 {
                return;
            }
            paired.vpn_keys = Some((key.to_owned(), secret.to_owned()));
        }
        let Some((public, private)) = &paired.vpn_keys else {
            return;
        };
        if public != key {
            return;
        }
        let config = config.replace(
            "PrivateKey = (kept on this device)",
            &format!("PrivateKey = {private}"),
        );
        let version = data_encoding::HEXLOWER.encode(&Sha256::digest(config.as_bytes()));
        if let Ok(bytes) = std::fs::read(&record) {
            let Ok((uuid, old)) = serde_json::from_slice::<(String, String)>(&bytes) else {
                return;
            };
            if owned_profile(&uuid, id).await {
                if old == version {
                    return;
                }
                if !nmcli(&["connection", "delete", "uuid", &uuid]).await {
                    return;
                }
            }
        }
        let iface = vpn_interface(id);
        let file = dir.join(format!("{iface}.conf"));
        if std::fs::create_dir_all(&dir)
            .and_then(|_| std::fs::create_dir_all(record.parent().unwrap()))
            .and_then(|_| {
                std::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(&file)
            })
            .and_then(|mut f| f.write_all(config.as_bytes()))
            .is_err()
        {
            return;
        }
        let result = tokio::process::Command::new("nmcli")
            .env("LC_ALL", "C")
            .args(["connection", "import", "type", "wireguard", "file"])
            .arg(&file)
            .output()
            .await;
        let _ = std::fs::remove_file(file);
        let Ok(out) = result else { return };
        if !out.status.success() {
            return;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let Some(uuid) = text
            .split(['(', ')'])
            .find(|s| s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
        else {
            return;
        };
        if !owned_profile(uuid, id).await {
            return;
        }
        let name = format!("enzimOS Server VPN ({})", paired.info.server);
        let tmp = record.with_extension("tmp");
        if !nmcli(&[
            "connection",
            "modify",
            "uuid",
            uuid,
            "connection.id",
            &name,
            "connection.autoconnect",
            "yes",
        ])
        .await
            || std::fs::write(&tmp, serde_json::to_vec(&(uuid, version)).unwrap())
                .and_then(|()| std::fs::rename(tmp, record))
                .is_err()
        {
            nmcli(&["connection", "delete", "uuid", uuid]).await;
        }
    }

    fn tls_files(&self, id: &str, paired: &Paired) -> Option<(PathBuf, PathBuf)> {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let dir = self.runtime.as_ref()?.join(id);
        let made = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .and_then(|()| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)));
        match made.and_then(|()| paired.write_tls_files(&dir)) {
            Ok(files) => Some(files),
            Err(e) => {
                eprintln!("enzimos-server-link: TLS files not written: {e}");
                None
            }
        }
    }

    /// Registers the server as an AI provider, or removes it, and restarts
    /// the gateway when that changed what it would read.
    async fn provider(&self, id: &str, server: Option<(&Paired, &(PathBuf, PathBuf))>) {
        let Some(dir) = &self.providers else {
            return;
        };
        let path = dir.join(format!("server-{id}.json"));
        let wanted = server.map(|(paired, (ca, identity))| {
            let host = if paired.host.contains(':') {
                format!("[{}]", paired.host)
            } else {
                paired.host.clone()
            };
            let name = format!("server-{id}");
            serde_json::to_vec_pretty(&json!({
                "providers": {
                    name: {
                        "kind": "enzimos-server",
                        "enabled": true,
                        "label": paired.info.server,
                        "base_url": format!("https://{host}:{}/api/v1/device/ai/v1", paired.device_port),
                        "ca_file": ca,
                        "identity_file": identity,
                        "capabilities": ["chat"],
                    }
                }
            }))
            .unwrap_or_default()
        });
        let current = std::fs::read(&path).ok();
        if current == wanted {
            return;
        }
        let written = match &wanted {
            Some(contents) => std::fs::create_dir_all(dir).and_then(|()| {
                use std::io::Write;
                use std::os::unix::fs::OpenOptionsExt;
                let tmp = path.with_extension("tmp");
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(true)
                    .mode(0o600)
                    .open(&tmp)?;
                file.write_all(contents)?;
                std::fs::rename(&tmp, &path)
            }),
            None => std::fs::remove_file(&path),
        };
        if let Err(e) = written {
            eprintln!("enzimos-server-link: AI provider not updated: {e}");
            return;
        }
        let _ = tokio::process::Command::new("systemctl")
            .args(["--user", "try-restart", GATEWAY_UNIT])
            .status()
            .await;
    }

    fn read_locations(&self) -> BTreeMap<String, BTreeMap<String, String>> {
        self.locations
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn write_locations(&self, all: &BTreeMap<String, BTreeMap<String, String>>) {
        let Some(path) = &self.locations else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, serde_json::to_vec(all).unwrap_or_default());
    }

    /// Adds each share as a saved location in Files with the share password,
    /// and removes the ones the account lost.
    async fn shares(&self, id: &str, paired: &Paired) {
        let Some(session) = &self.session else {
            return;
        };
        let credentials = &paired.info.credentials;
        let mut all = self.read_locations();
        let mut mine = all.remove(id).unwrap_or_default();
        let host = if paired.host.contains(':') {
            format!("[{}]", paired.host)
        } else {
            paired.host.clone()
        };
        for share in &credentials.shares {
            let uri = format!("smb://{}@{host}/{}", credentials.share_user, share.name);
            let display = share.display_name.as_deref().unwrap_or(&share.name);
            let label = format!("{display} on {}", paired.info.server);
            let mut options: HashMap<&str, Variant<'_>> = HashMap::new();
            options.insert("save", Variant::from(true));
            options.insert("group", Variant::from(paired.info.server.as_str()));
            let added: zbus::Result<String> = session
                .call_method(
                    Some(MOUNT),
                    MOUNT_PATH,
                    Some(MOUNT),
                    "AddLocation",
                    &(uri.as_str(), label.as_str(), options),
                )
                .await
                .and_then(|m| m.body().deserialize());
            let location = match added {
                Ok(location) => location,
                Err(e) => {
                    eprintln!(
                        "enzimos-server-link: share {} not added to Files: {e}",
                        share.name
                    );
                    continue;
                }
            };
            if let Some(password) = &credentials.share_password
                && let Err(e) =
                    set_password(session, &location, &credentials.share_user, password).await
            {
                eprintln!("enzimos-server-link: share password not given to Files: {e}");
            }
            mine.insert(share.name.clone(), location);
        }
        let gone: Vec<String> = mine
            .keys()
            .filter(|name| !credentials.shares.iter().any(|s| &s.name == *name))
            .cloned()
            .collect();
        for name in gone {
            if let Some(location) = mine.remove(&name) {
                remove_location(session, &location).await;
            }
        }
        all.insert(id.to_owned(), mine);
        self.write_locations(&all);
    }

    async fn remove_shares(&self, id: &str) {
        let mut all = self.read_locations();
        let Some(mine) = all.remove(id) else {
            return;
        };
        if let Some(session) = &self.session {
            for location in mine.values() {
                remove_location(session, location).await;
            }
        }
        self.write_locations(&all);
    }

    /// Shows a server event as a desktop notification whose default action
    /// opens the dashboard.
    pub async fn notify(&self, paired: &Paired, title: &str, body: &str) {
        self.show(paired, title, body, &[]).await;
    }

    /// The server shuts down on UPS battery and this computer is on the
    /// same UPS: shows why and whether this computer follows. Returns
    /// whether to power off after the warning; a computer running on its own
    /// battery stays on.
    pub async fn power_warning(
        &self,
        server: &str,
        paired: &Paired,
        reason: &str,
        in_seconds: u64,
    ) -> Option<u64> {
        self.session.as_ref()?;
        if on_own_battery() {
            self.show(
                paired,
                "Shutting down on UPS battery",
                &format!("{reason}. This computer runs on its own battery, so it stays on."),
                &[],
            )
            .await;
            return None;
        }
        let id = self
            .show(
                paired,
                "Shutting down on UPS battery",
                &format!("{reason}. Save your work: this computer shuts down in {in_seconds} seconds too."),
                &["stay-on", "Keep this computer on"],
            )
            .await;
        let id = id?;
        let generation = self
            .generation
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let old = self.power_off.lock().await.insert(
            server.to_owned(),
            PendingPowerOff {
                notification: id,
                generation,
                countdown: None,
            },
        );
        if let Some(task) = old.and_then(|o| o.countdown) {
            task.abort();
        }
        Some(generation)
    }

    /// Keeps the countdown of a warning, so it can be cancelled.
    pub async fn set_countdown(
        &self,
        server: &str,
        generation: u64,
        task: tokio::task::JoinHandle<()>,
    ) {
        match self.power_off.lock().await.get_mut(server) {
            Some(p) if p.generation == generation => p.countdown = Some(task),
            _ => task.abort(),
        }
    }

    /// The server called its shutdown off: so does this computer.
    pub async fn power_back(&self, server: &str, paired: &Paired) {
        let Some(p) = self.power_off.lock().await.remove(server) else {
            return;
        };
        if let Some(task) = p.countdown {
            task.abort();
        }
        self.show(
            paired,
            "Power is back",
            "The shutdown is called off; this computer stays on.",
            &[],
        )
        .await;
    }

    /// Powers off when the countdown of exactly this warning ends, unless
    /// the user kept the computer on or the server called it off.
    pub async fn power_off(&self, server: &str, generation: u64) {
        {
            let mut pending = self.power_off.lock().await;
            if pending
                .get(server)
                .is_none_or(|p| p.generation != generation)
            {
                return;
            }
            pending.remove(server);
        }
        let system = match zbus::Connection::system().await {
            Ok(c) => c,
            Err(e) => return eprintln!("enzimos-server-link: cannot reach logind: {e}"),
        };
        if let Err(e) = system
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "PowerOff",
                &(false,),
            )
            .await
        {
            eprintln!("enzimos-server-link: cannot power off: {e}");
        }
    }

    async fn show(&self, paired: &Paired, title: &str, body: &str, extra: &[&str]) -> Option<u32> {
        let Some(session) = &self.session else {
            return None;
        };
        let summary = format!("{} · {title}", paired.info.server);
        let mut actions = vec!["default", "Open dashboard"];
        actions.extend_from_slice(extra);
        let hints: HashMap<&str, Variant<'_>> =
            HashMap::from([("desktop-entry", Variant::from("dev.enzim.Settings"))]);
        let reply: zbus::Result<u32> = session
            .call_method(
                Some("org.freedesktop.Notifications"),
                "/org/freedesktop/Notifications",
                Some("org.freedesktop.Notifications"),
                "Notify",
                &(
                    "enzimOS Server",
                    0u32,
                    "network-server",
                    summary.as_str(),
                    body,
                    actions,
                    hints,
                    -1i32,
                ),
            )
            .await
            .and_then(|m| m.body().deserialize());
        match reply {
            Ok(id) => {
                let mut open = self.notifications.lock().await;
                if open.len() > 64 {
                    open.clear();
                }
                open.insert(id, dashboard_url(paired));
                Some(id)
            }
            Err(e) => {
                eprintln!("enzimos-server-link: notification not shown: {e}");
                None
            }
        }
    }

    /// Opens the dashboard when a notification's default action is invoked.
    pub async fn action_invoked(&self, id: u32, action: &str) {
        if action == "stay-on" {
            let mut pending = self.power_off.lock().await;
            let server = pending
                .iter()
                .find(|(_, p)| p.notification == id)
                .map(|(s, _)| s.clone());
            if let Some(task) = server
                .and_then(|s| pending.remove(&s))
                .and_then(|p| p.countdown)
            {
                task.abort();
            }
        }
        if action != "default" {
            self.notifications.lock().await.remove(&id);
            return;
        }
        if let Some(url) = self.notifications.lock().await.remove(&id) {
            open_url(&url);
        }
    }
}

async fn set_password(
    session: &zbus::Connection,
    location: &str,
    user: &str,
    password: &str,
) -> Result<(), String> {
    let fd = sealed(password.as_bytes()).map_err(|e| e.to_string())?;
    session
        .call_method(
            Some(MOUNT),
            MOUNT_PATH,
            Some(MOUNT),
            "SetPassword",
            &(location, user, "", zbus::Fd::from(&fd)),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

async fn remove_location(session: &zbus::Connection, location: &str) {
    let _ = session
        .call_method(
            Some(MOUNT),
            MOUNT_PATH,
            Some(MOUNT),
            "RemoveLocation",
            &(location,),
        )
        .await;
}

/// A sealed, private memory file holding `bytes`, the way Files and the
/// system backup service take secrets.
pub fn sealed(bytes: &[u8]) -> std::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{MemfdFlags, Mode, SealFlags};
    use std::io::{Seek, SeekFrom, Write};
    let fd = rustix::fs::memfd_create(
        "enzimos-server-link-secret",
        MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING,
    )?;
    rustix::fs::fchmod(&fd, Mode::RUSR | Mode::WUSR)?;
    let mut file = std::fs::File::from(fd);
    file.write_all(bytes)?;
    file.seek(SeekFrom::Start(0))?;
    rustix::fs::fcntl_add_seals(
        &file,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    Ok(std::os::fd::OwnedFd::from(file))
}

/// Whether this computer has a battery and no mains power now.
fn on_own_battery() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/class/power_supply") else {
        return false;
    };
    let mut battery = false;
    for entry in entries.flatten() {
        let read = |f: &str| std::fs::read_to_string(entry.path().join(f)).unwrap_or_default();
        match read("type").trim() {
            "Mains" if read("online").trim() == "1" => return false,
            "Battery" if read("scope").trim() != "Device" => battery = true,
            _ => {}
        }
    }
    battery
}

/// A shutdown this computer follows.
pub struct PendingPowerOff {
    notification: u32,
    generation: u64,
    countdown: Option<tokio::task::JoinHandle<()>>,
}

/// The interface of a server's VPN on this computer: unique per server and
/// within Linux's 15 bytes.
pub fn vpn_interface(id: &str) -> String {
    format!("wg-{}", &id[..id.len().min(12)])
}

async fn owned_profile(uuid: &str, id: &str) -> bool {
    tokio::process::Command::new("nmcli")
        .args([
            "-g",
            "connection.type,connection.interface-name",
            "connection",
            "show",
            "uuid",
            uuid,
        ])
        .output()
        .await
        .is_ok_and(|o| {
            o.status.success()
                && String::from_utf8_lossy(&o.stdout).trim()
                    == format!("wireguard\n{}", vpn_interface(id))
        })
}

async fn nmcli(args: &[&str]) -> bool {
    match tokio::process::Command::new("nmcli")
        .args(args)
        .output()
        .await
    {
        Ok(o) if o.status.success() => true,
        Ok(o) => {
            eprintln!(
                "enzimos-server-link: nmcli {}: {}",
                args.get(1).unwrap_or(&""),
                String::from_utf8_lossy(&o.stderr).trim()
            );
            false
        }
        Err(e) => {
            eprintln!("enzimos-server-link: nmcli: {e}");
            false
        }
    }
}
