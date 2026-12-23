//! `dev.enzim.ServerLink1`: the session service Settings talks to.
//!
//! It finds servers on the network, pairs with them, keeps each pairing in
//! the keyring and stays connected to each paired server's event stream:
//! server events become desktop notifications, and new credentials reach
//! Files and the AI gateway without the person doing anything.

use std::collections::{BTreeMap, HashMap};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::time::Duration;

use enzimos_server_protocol::{DeviceFeature, ShareProtection};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use zbus::OwnedFd;
use zbus::object_server::SignalEmitter;

use crate::integrations::Integrations;
use crate::store::{Store, server_id};
use crate::{CLIENT_TOO_OLD, Error, PORT, Paired, Pairing};

pub const NAME: &str = "dev.enzim.ServerLink1";
pub const PATH: &str = "/dev/enzim/ServerLink1";
const SECRET_LIMIT: usize = 1024;
const DISCOVERY: Duration = Duration::from_secs(3);
const SERVICE_TYPE: &str = "_enzimos-server._tcp.local.";

/// Errors Settings can tell apart.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "dev.enzim.ServerLink1.Error")]
pub enum LinkError {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The name or password is wrong.
    WrongCredentials(String),
    /// The account needs its second factor.
    SecondFactorRequired(String),
    /// The typed code was not the one the server showed.
    CodeMismatch(String),
    /// The server did not answer.
    Unreachable(String),
    /// This computer needs an update to work with the server.
    UpdateComputer(String),
    /// The server needs an update to work with this computer.
    UpdateServer(String),
    /// The server refused; the message is its error code.
    Refused(String),
    NotFound(String),
    Invalid(String),
    Failed(String),
}

impl From<Error> for LinkError {
    fn from(e: Error) -> Self {
        match e {
            Error::Unreachable(m) => LinkError::Unreachable(m),
            Error::Tls(m) => LinkError::Unreachable(m),
            Error::CodeMismatch => LinkError::CodeMismatch("the codes did not match".into()),
            Error::Refused { code, .. } if code == "wrong-credentials" => {
                LinkError::WrongCredentials(code)
            }
            Error::Refused { code, .. } if code == "totp-required" => {
                LinkError::SecondFactorRequired(code)
            }
            Error::Refused { code, .. } if code == "pairing-not-found" => {
                LinkError::CodeMismatch(code)
            }
            Error::Refused { code, .. } if code == CLIENT_TOO_OLD => {
                LinkError::UpdateComputer(code)
            }
            Error::Refused { code, .. } => LinkError::Refused(code),
            Error::ServerTooOld => LinkError::UpdateServer(e.to_string()),
            Error::Protocol(m) => LinkError::Failed(m),
        }
    }
}

/// What the service knows about one paired server right now.
struct Server {
    paired: Paired,
    online: bool,
    /// The server removed this computer.
    removed: bool,
    /// What needs an update before the two work together again: `computer`
    /// or `server`.
    update: Option<&'static str>,
    /// Cached per-share protection metadata from `/api/v1/device/shares`.
    /// Retained while offline so Files can degrade gracefully.
    share_protections: Vec<ShareProtection>,
    events: Option<tokio::task::JoinHandle<()>>,
}

struct Inner<S: Store> {
    store: S,
    servers: Mutex<BTreeMap<String, Server>>,
    pairings: Mutex<HashMap<String, Pairing>>,
    integrations: Integrations,
    connection: Mutex<Option<zbus::Connection>>,
}

/// The service object.
pub struct Link<S: Store + 'static> {
    inner: Arc<Inner<S>>,
}

impl<S: Store + 'static> Clone for Link<S> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

/// `host`, `host:port`, `[v6]:port` or a bare IPv6 address.
pub fn parse_address(address: &str) -> Result<(String, u16), String> {
    let address = address
        .trim()
        .trim_start_matches("https://")
        .trim_end_matches('/');
    if address.is_empty() || address.len() > 255 {
        return Err("enter the server's name or address".into());
    }
    if let Some(rest) = address.strip_prefix('[') {
        let (host, port) = rest.split_once(']').ok_or("bad address")?;
        let port = match port.strip_prefix(':') {
            Some(p) => p.parse().map_err(|_| "bad port")?,
            None => PORT,
        };
        return Ok((host.to_owned(), port));
    }
    if address.matches(':').count() > 1 {
        return Ok((address.to_owned(), PORT));
    }
    match address.split_once(':') {
        Some((host, port)) => Ok((host.to_owned(), port.parse().map_err(|_| "bad port")?)),
        None => Ok((address.to_owned(), PORT)),
    }
}

fn read_secret(fd: &OwnedFd) -> Result<String, LinkError> {
    use std::io::Read;
    let duplicate = fd
        .as_fd()
        .try_clone_to_owned()
        .map_err(|e| LinkError::Invalid(e.to_string()))?;
    let mut file = std::fs::File::from(duplicate);
    let mut buffer = Vec::new();
    std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(0)).ok();
    file.by_ref()
        .take(SECRET_LIMIT as u64 + 1)
        .read_to_end(&mut buffer)
        .map_err(|e| LinkError::Invalid(e.to_string()))?;
    if buffer.len() > SECRET_LIMIT {
        return Err(LinkError::Invalid("the password is too long".into()));
    }
    String::from_utf8(buffer).map_err(|_| LinkError::Invalid("the password is not text".into()))
}

fn parse_features(names: &[String]) -> Result<Vec<DeviceFeature>, LinkError> {
    names
        .iter()
        .map(|n| {
            DeviceFeature::parse(n)
                .ok_or_else(|| LinkError::Invalid(format!("unknown feature {n}")))
        })
        .collect()
}

/// The `share` of a `BackupRemoteShareSetup` call for `paired`.
pub fn destination(paired: &Paired) -> Value {
    json!({
        "kind": "server",
        "host": paired.host,
        "port": paired.device_port,
        "repository": paired.info.device.id,
        "ca_pem": paired.ca_pem,
    })
}

fn server_json(id: &str, s: &Server) -> Value {
    let info = &s.paired.info;
    json!({
        "id": id,
        "name": info.server,
        "host": s.paired.host,
        "port": s.paired.port,
        "account": info.credentials.share_user,
        "role": info.role,
        "deviceId": info.device.id,
        "deviceName": info.device.name,
        "features": info.device.features,
        "online": s.online,
        "removed": s.removed,
        "update": s.update,
        "shares": info.credentials.shares,
        "shareProtections": s.share_protections,
        "aiModels": info.ai_models,
        "backupsReady": info.backups_ready,
        "backups": info.backups,
        "trusted": crate::trust::check(&s.paired.ca_pem)
            .is_ok_and(|checked| crate::trust::trusted(&checked.fingerprint)),
    })
}

impl<S: Store + 'static> Link<S> {
    pub fn new(store: S, integrations: Integrations) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                servers: Mutex::default(),
                pairings: Mutex::default(),
                integrations,
                connection: Mutex::default(),
            }),
        }
    }

    pub fn integrations(&self) -> &Integrations {
        &self.inner.integrations
    }

    /// Loads the pairings and connects to each server.
    pub async fn start(&self, connection: zbus::Connection) {
        *self.inner.connection.lock().await = Some(connection);
        match self.inner.store.load().await {
            Ok(saved) => {
                for (id, paired) in saved {
                    self.add(id, paired).await;
                }
            }
            Err(e) => eprintln!("enzimos-server-link: pairings not loaded: {e}"),
        }
    }

    async fn add(&self, id: String, paired: Paired) {
        let mut servers = self.inner.servers.lock().await;
        if let Some(old) = servers.remove(&id)
            && let Some(task) = old.events
        {
            task.abort();
        }
        let events = tokio::spawn(self.clone().follow(id.clone()));
        servers.insert(
            id,
            Server {
                paired,
                online: false,
                removed: false,
                update: None,
                share_protections: Vec::new(),
                events: Some(events),
            },
        );
    }

    async fn changed(&self) {
        let connection = self.inner.connection.lock().await.clone();
        if let Some(connection) = connection
            && let Ok(emitter) = SignalEmitter::new(&connection, PATH)
        {
            let _ = Self::changed_signal(&emitter).await;
        }
    }

    async fn paired(&self, id: &str) -> Option<Paired> {
        self.inner
            .servers
            .lock()
            .await
            .get(id)
            .map(|s| s.paired.clone())
    }

    /// Fetches the device's current information and brings Files, the AI
    /// gateway and the TLS files up to date.
    async fn refresh(&self, id: &str) -> Result<(), Error> {
        let Some(mut paired) = self.paired(id).await else {
            return Ok(());
        };
        paired.refresh().await?;
        let protections = paired.shares().await.ok().flatten();
        // The key pair belongs in the pairing store, never in the
        // non-secret NetworkManager profile index.
        self.inner.integrations.refresh_vpn(id, &mut paired).await;
        if let Some(server) = self.inner.servers.lock().await.get_mut(id) {
            server.paired = paired.clone();
            if let Some(protections) = protections {
                server.share_protections = protections;
            }
        }
        if let Err(e) = self.inner.store.save(id, &paired).await {
            eprintln!("enzimos-server-link: pairing not saved: {e}");
        }
        self.inner.integrations.apply(id, &paired).await;
        self.changed().await;
        Ok(())
    }

    async fn set_update(&self, id: &str, update: Option<&'static str>) {
        let mut servers = self.inner.servers.lock().await;
        let Some(server) = servers.get_mut(id).filter(|s| s.update != update) else {
            return;
        };
        server.update = update;
        drop(servers);
        self.changed().await;
    }

    async fn set_online(&self, id: &str, online: bool, removed: bool) {
        let mut changed = false;
        if let Some(server) = self.inner.servers.lock().await.get_mut(id) {
            changed = server.online != online || server.removed != removed;
            server.online = online;
            server.removed = removed;
        }
        if changed {
            self.changed().await;
        }
    }

    /// Follows the server's event stream for as long as the pairing exists,
    /// reconnecting with a growing pause.
    fn follow(self, id: String) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        // Boxed with an explicit `Send`: a rename starts a new follower from
        // inside this one, which the compiler can't check through the cycle.
        Box::pin(async move {
            let mut pause = Duration::from_secs(2);
            loop {
                let Some(paired) = self.paired(&id).await else {
                    return;
                };
                match self.listen(&id, &paired).await {
                    Err(Error::Refused { status: 401, .. }) => {
                        // The server forgot this computer.
                        self.set_online(&id, false, true).await;
                        self.inner.integrations.withdraw(&id).await;
                        return;
                    }
                    Err(Error::Refused { code, .. }) if code == CLIENT_TOO_OLD => {
                        self.set_update(&id, Some("computer")).await;
                    }
                    Err(Error::ServerTooOld) => self.set_update(&id, Some("server")).await,
                    Ok(()) => pause = Duration::from_secs(2),
                    Err(_) => {}
                }
                self.set_online(&id, false, false).await;
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(60));
            }
        })
    }

    async fn listen(&self, id: &str, paired: &Paired) -> Result<(), Error> {
        use http_body_util::BodyExt;
        let response = paired
            .client()?
            .send("GET", "/api/v1/device/events", None)
            .await?;
        if !response.status().is_success() {
            return Err(Error::Refused {
                status: response.status().as_u16(),
                code: "events".into(),
            });
        }
        self.refresh(id).await?;
        self.set_update(id, None).await;
        self.set_online(id, true, false).await;
        let mut body = response.into_body();
        let mut buffer = String::new();
        let mut refresh = tokio::time::interval(Duration::from_secs(60));
        refresh.tick().await;
        loop {
            let frame = tokio::select! {
                _=refresh.tick()=>{ self.refresh(id).await?;continue; },
                frame=body.frame()=>match frame{Some(f)=>f,None=>break},
            };
            let frame = frame.map_err(|e| Error::Unreachable(e.to_string()))?;
            let Some(data) = frame.data_ref() else {
                continue;
            };
            buffer.push_str(&String::from_utf8_lossy(data));
            while let Some(end) = buffer.find("\n\n") {
                let event: String = buffer.drain(..end + 2).collect();
                if self.handle(id, paired, &event).await {
                    // The pairing moved to a new id; its own task follows it.
                    return Ok(());
                }
            }
            if buffer.len() > 64 * 1024 {
                buffer.clear();
            }
        }
        Ok(())
    }

    /// Acts on one event. True when the pairing moved to a new id, so this
    /// stream should end.
    async fn handle(&self, id: &str, paired: &Paired, event: &str) -> bool {
        let mut kind = "";
        let mut data = String::new();
        for line in event.lines() {
            if let Some(v) = line.strip_prefix("event:") {
                kind = v.trim();
            } else if let Some(v) = line.strip_prefix("data:") {
                data.push_str(v.trim_start());
            }
        }
        match kind {
            "renamed" => {
                if let Ok(r) = serde_json::from_str::<Value>(&data) {
                    return self.renamed(id, paired, &r).await;
                }
            }
            "credentials" => {
                if let Err(e) = self.refresh(id).await {
                    eprintln!("enzimos-server-link: refresh after a credential change failed: {e}");
                }
            }
            "power" => {
                let Ok(p) = serde_json::from_str::<Value>(&data) else {
                    return false;
                };
                if p["cancel"] == true {
                    self.inner.integrations.power_back(id, paired).await;
                    return false;
                }
                let reason = p["reason"].as_str().unwrap_or("The UPS battery is low");
                // Half the server's own warning, so this computer is off
                // first; at once in an emergency.
                let wait = (p["inSeconds"].as_u64().unwrap_or(60) / 2).min(60);
                if let Some(generation) = self
                    .inner
                    .integrations
                    .power_warning(id, paired, reason, wait)
                    .await
                {
                    let this = self.clone();
                    let server = id.to_owned();
                    let task = tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(wait)).await;
                        this.inner.integrations.power_off(&server, generation).await;
                    });
                    self.inner
                        .integrations
                        .set_countdown(id, generation, task)
                        .await;
                }
            }
            "notification" => {
                if let Ok(n) = serde_json::from_str::<Value>(&data) {
                    self.inner
                        .integrations
                        .notify(
                            paired,
                            n["title"].as_str().unwrap_or_default(),
                            n["body"].as_str().unwrap_or_default(),
                        )
                        .await;
                }
            }
            _ => {}
        }
        false
    }

    /// The server was renamed: it has a new name and a new CA. The pairing
    /// moves to the new name (when it was reached by the old name; an
    /// address or other name stays) and to the id of the new CA; the desktop trusts the new
    /// CA in place of the old one.
    async fn renamed(&self, id: &str, old: &Paired, r: &Value) -> bool {
        let (Some(name), Some(host), Some(ca)) =
            (r["name"].as_str(), r["host"].as_str(), r["caPem"].as_str())
        else {
            return false;
        };
        let mut paired = old.clone();
        paired.host = renamed_host(&old.host, &old.info.server, name).unwrap_or_else(|| {
            if old.host.is_empty() {
                host.to_owned()
            } else {
                old.host.clone()
            }
        });
        paired.ca_pem = ca.to_owned();
        let new_id = server_id(&paired);
        if new_id.is_empty() || new_id == id {
            return false;
        }
        if let Err(e) = self.inner.store.save(&new_id, &paired).await {
            eprintln!("enzimos-server-link: the renamed server was not saved: {e}");
            return false;
        }
        let _ = self.inner.store.remove(id).await;
        self.inner.integrations.withdraw(id).await;
        // This runs on the old pairing's own task, so it is let go rather
        // than aborted; it ends when this returns.
        drop(self.inner.servers.lock().await.remove(id));
        self.add(new_id.clone(), paired.clone()).await;
        self.inner.integrations.apply(&new_id, &paired).await;
        self.inner
            .integrations
            .notify(
                &paired,
                "Renamed",
                &format!("The server is now called {name}."),
            )
            .await;
        if self.inner.integrations.desktop() {
            let (new_ca, old_ca, host) = (
                paired.ca_pem.clone(),
                old.ca_pem.clone(),
                paired.host.clone(),
            );
            tokio::spawn(async move {
                if let Err(e) = crate::trust::install(&new_ca, &host).await {
                    eprintln!("enzimos-server-link: the server's new CA is not trusted: {e}");
                }
                if let Err(e) = crate::trust::remove(&old_ca).await {
                    eprintln!("enzimos-server-link: the server's old CA is still trusted: {e}");
                }
            });
        }
        self.changed().await;
        true
    }

    async fn forget(&self, id: &str) -> Result<(), LinkError> {
        // The server's CA goes first: a pairing whose CA could not be removed
        // stays, so it can be forgotten again.
        let ca = self.paired(id).await.map(|p| p.ca_pem);
        if self.inner.integrations.desktop()
            && let Some(ca) = ca
            && let Err(e) = crate::trust::remove(&ca).await
        {
            return Err(LinkError::Failed(format!(
                "the server's certificate is still trusted: {e}"
            )));
        }
        let server = self.inner.servers.lock().await.remove(id);
        let Some(server) = server else {
            return Err(LinkError::NotFound(id.to_owned()));
        };
        if let Some(task) = server.events {
            task.abort();
        }
        if !server.removed
            && let Err(e) = server.paired.unpair().await
        {
            eprintln!("enzimos-server-link: the server was not told: {e}");
        }
        self.inner.integrations.withdraw(id).await;
        self.inner
            .store
            .remove(id)
            .await
            .map_err(LinkError::Failed)?;
        self.changed().await;
        Ok(())
    }
}

#[zbus::interface(name = "dev.enzim.ServerLink1")]
impl<S: Store + 'static> Link<S> {
    /// Servers announcing themselves on the network, as JSON
    /// `[{name, host, port, addresses, paired}]`.
    async fn discover(&self) -> Result<String, LinkError> {
        let found = tokio::task::spawn_blocking(|| {
            let daemon = mdns_sd::ServiceDaemon::new().map_err(|e| e.to_string())?;
            let receiver = daemon.browse(SERVICE_TYPE).map_err(|e| e.to_string())?;
            let deadline = std::time::Instant::now() + DISCOVERY;
            let mut found = BTreeMap::new();
            while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
                match receiver.recv_timeout(left) {
                    Ok(mdns_sd::ServiceEvent::ServiceResolved(service)) => {
                        let name = service
                            .fullname
                            .strip_suffix(&format!(".{SERVICE_TYPE}"))
                            .unwrap_or(&service.fullname)
                            .to_owned();
                        let mut addresses: Vec<String> = service
                            .addresses
                            .iter()
                            .map(|a| a.to_ip_addr())
                            .filter(|a| !a.is_loopback())
                            .map(|a| a.to_string())
                            .collect();
                        addresses.sort();
                        found.insert(
                            name.clone(),
                            (
                                name,
                                service.host.trim_end_matches('.').to_owned(),
                                service.port,
                                addresses,
                            ),
                        );
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let _ = daemon.shutdown();
            Ok::<_, String>(found)
        })
        .await
        .map_err(|e| LinkError::Failed(e.to_string()))?
        .map_err(LinkError::Unreachable)?;
        let servers = self.inner.servers.lock().await;
        let list: Vec<Value> = found
            .into_values()
            .map(|(name, host, port, addresses)| {
                let paired = servers.values().any(|s| {
                    s.paired.host.eq_ignore_ascii_case(&host)
                        || addresses.contains(&s.paired.host)
                        || s.paired.info.server.eq_ignore_ascii_case(&name)
                });
                json!({"name": name, "host": host, "port": port, "addresses": addresses, "paired": paired})
            })
            .collect();
        Ok(Value::Array(list).to_string())
    }

    /// Paired servers, as JSON.
    async fn list(&self) -> String {
        let servers = self.inner.servers.lock().await;
        Value::Array(servers.iter().map(|(id, s)| server_json(id, s)).collect()).to_string()
    }

    /// Refreshes per-share protection metadata concurrently from every online
    /// paired server with the Files feature and returns the updated `List` JSON.
    async fn refresh_shares(&self) -> String {
        let targets: Vec<(String, Paired)> = {
            let servers = self.inner.servers.lock().await;
            servers
                .iter()
                .filter(|(_, s)| {
                    s.online
                        && !s.removed
                        && s.paired
                            .info
                            .device
                            .features
                            .contains(&DeviceFeature::Files)
                })
                .map(|(id, s)| (id.clone(), s.paired.clone()))
                .collect()
        };
        let mut set = tokio::task::JoinSet::new();
        for (id, paired) in targets {
            set.spawn(async move { (id, paired.shares().await) });
        }
        let mut any_changed = false;
        while let Some(joined) = set.join_next().await {
            if let Ok((id, Ok(Some(protections)))) = joined {
                let mut servers = self.inner.servers.lock().await;
                if let Some(server) = servers.get_mut(&id)
                    && server.share_protections != protections
                {
                    server.share_protections = protections;
                    any_changed = true;
                }
            }
        }
        if any_changed {
            self.changed().await;
        }
        let servers = self.inner.servers.lock().await;
        Value::Array(servers.iter().map(|(id, s)| server_json(id, s)).collect()).to_string()
    }

    /// Signs in to the server at `address`; the server then shows a code.
    /// The password arrives as a file descriptor, never as a string.
    /// Returns JSON `{pairingId, fingerprint, expiresAt}`.
    async fn start_pairing(
        &self,
        address: String,
        account: String,
        password: OwnedFd,
        second_factor: String,
        device_name: String,
    ) -> Result<String, LinkError> {
        let (host, port) = parse_address(&address).map_err(LinkError::Invalid)?;
        let password = read_secret(&password)?;
        let totp = (!second_factor.trim().is_empty()).then_some(second_factor.trim());
        let pairing =
            crate::start(&host, port, account.trim(), &password, totp, &device_name).await?;
        let reply = json!({
            "pairingId": pairing.pairing_id,
            "fingerprint": pairing.ca_fingerprint(),
            "expiresAt": pairing.expires_at,
            "server": pairing.server,
        });
        let mut pairings = self.inner.pairings.lock().await;
        if pairings.len() >= 8 {
            pairings.clear();
        }
        pairings.insert(pairing.pairing_id.clone(), pairing);
        Ok(reply.to_string())
    }

    /// Finishes a pairing with the code the person typed and the features
    /// they chose. Returns the server's id.
    async fn finish_pairing(
        &self,
        pairing_id: String,
        code: String,
        features: Vec<String>,
    ) -> Result<String, LinkError> {
        let features = parse_features(&features)?;
        let pairing = self
            .inner
            .pairings
            .lock()
            .await
            .remove(&pairing_id)
            .ok_or_else(|| LinkError::NotFound(pairing_id.clone()))?;
        let paired = crate::finish(pairing, &code, &features).await?;
        let id = server_id(&paired);
        self.inner
            .store
            .save(&id, &paired)
            .await
            .map_err(LinkError::Failed)?;
        self.add(id.clone(), paired.clone()).await;
        self.inner.integrations.apply(&id, &paired).await;
        self.changed().await;
        // Browsers trust the server's own names once an administrator agrees;
        // pairing does not wait for the answer.
        if self.inner.integrations.desktop() {
            let link = self.clone();
            let (ca, host) = (paired.ca_pem.clone(), paired.host.clone());
            tokio::spawn(async move {
                if let Err(e) = crate::trust::install(&ca, &host).await {
                    eprintln!("enzimos-server-link: the server's CA is not trusted: {e}");
                }
                link.changed().await;
            });
        }
        Ok(id)
    }

    /// Forgets a pairing started with `StartPairing`.
    async fn cancel_pairing(&self, pairing_id: String) {
        self.inner.pairings.lock().await.remove(&pairing_id);
    }

    /// Turns features on or off for a paired server.
    async fn set_features(&self, id: String, features: Vec<String>) -> Result<(), LinkError> {
        let features = parse_features(&features)?;
        let paired = self
            .paired(&id)
            .await
            .ok_or_else(|| LinkError::NotFound(id.clone()))?;
        paired
            .client()?
            .json::<Value>(
                "PUT",
                "/api/v1/device/features",
                Some(&json!({ "features": features })),
            )
            .await?;
        self.refresh(&id).await?;
        Ok(())
    }

    /// What the system backup service needs to back this computer up to the
    /// server: the destination for `BackupRemoteShareSetup` and the device
    /// certificate with its key as a sealed private memory file. The
    /// backups feature must be on.
    async fn system_backup_destination(&self, id: String) -> Result<(String, OwnedFd), LinkError> {
        let paired = self
            .paired(&id)
            .await
            .ok_or_else(|| LinkError::NotFound(id.clone()))?;
        if !paired
            .info
            .device
            .features
            .contains(&DeviceFeature::Backups)
        {
            return Err(LinkError::Invalid("backups are off for this server".into()));
        }
        let identity = paired.identity();
        let fd = crate::integrations::sealed(
            format!("{}{}", identity.certificate, identity.key).as_bytes(),
        )
        .map_err(|e| LinkError::Failed(e.to_string()))?;
        Ok((destination(&paired).to_string(), fd.into()))
    }

    /// Removes this computer from the server and forgets the server.
    async fn forget_server(&self, id: String) -> Result<(), LinkError> {
        self.forget(&id).await
    }

    /// Opens the server's dashboard in the browser.
    async fn open_dashboard(&self, id: String) -> Result<(), LinkError> {
        let paired = self
            .paired(&id)
            .await
            .ok_or_else(|| LinkError::NotFound(id.clone()))?;
        crate::integrations::open_url(&crate::integrations::dashboard_url(&paired));
        Ok(())
    }

    /// Something in `List` changed.
    #[zbus(signal, name = "Changed")]
    async fn changed_signal(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// The address of a renamed server: the old name's label replaced, keeping
/// the rest (`tower.local` becomes `attic.local`, `tower.lan` becomes
/// `attic.lan`). `None` when the address isn't the old name (an IP address
/// or another name), which keeps working as it is.
pub fn renamed_host(host: &str, old_name: &str, new_name: &str) -> Option<String> {
    let (label, rest) = host
        .split_once('.')
        .map_or((host, None), |(l, r)| (l, Some(r)));
    (!old_name.is_empty() && label.eq_ignore_ascii_case(old_name))
        .then(|| rest.map_or_else(|| new_name.to_owned(), |r| format!("{new_name}.{r}")))
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_identity_reaches_the_system_service_sealed() {
        use std::io::Read;
        use std::os::unix::fs::MetadataExt;
        let fd = crate::integrations::sealed(b"certificate and key").unwrap();
        let seals = rustix::fs::fcntl_get_seals(&fd).unwrap();
        assert!(seals.contains(
            rustix::fs::SealFlags::SEAL
                | rustix::fs::SealFlags::GROW
                | rustix::fs::SealFlags::SHRINK
                | rustix::fs::SealFlags::WRITE
        ));
        let mut file = std::fs::File::from(fd);
        assert_eq!(file.metadata().unwrap().mode() & 0o777, 0o600);
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        assert_eq!(text, "certificate and key");
    }
}
