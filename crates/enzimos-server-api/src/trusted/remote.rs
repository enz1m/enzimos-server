use super::*;
mod netbird;
use std::collections::BTreeMap;
use tokio::process::Child;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/settings/app-access", get(read).post(update))
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Policy {
    enabled: bool,
    #[serde(default, rename = "controlUrl")]
    control: Option<String>,
    public: BTreeMap<String, Grant>,
    tailnet: BTreeMap<String, Grant>,
    #[serde(default)]
    netbird: BTreeMap<String, Grant>,
    #[serde(default, rename = "managementUrl")]
    management: Option<String>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    port: u16,
    dataset: String,
    domain: String,
}
impl Policy {
    fn dir(&self, svc: &Service) -> PathBuf {
        use sha2::{Digest, Sha256};
        match &self.control {
            None => svc.dir.join("tailscale"),
            Some(url) => svc.dir.join(format!(
                "tailnet-{}",
                &format!("{:x}", Sha256::digest(url.as_bytes()))[..32]
            )),
        }
    }
    fn load(svc: &Service) -> Result<Self> {
        match fs::read(svc.dir.join("app-access.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(Error::internal),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(Error::internal(e)),
        }
    }
    fn save(&self, svc: &Service) -> Result<()> {
        crate::prepare_private_dir(&svc.dir)?;
        crate::tls::write_atomic(
            &svc.dir.join("app-access.json"),
            &serde_json::to_vec(self).map_err(Error::internal)?,
            0o600,
        )
    }
}
struct App {
    id: String,
    name: String,
    port: u16,
    dataset: String,
    running: bool,
}
impl App {
    fn parse(v: &Value) -> Option<Self> {
        let id = v["id"].as_str()?;
        let port = u16::try_from(v["webPort"].as_u64()?).ok()?;
        if !dns_name(id)
            || id.contains('.')
            || id != id.to_ascii_lowercase()
            || port < 1024
            || !v["webUrl"].as_str()?.starts_with("https://")
        {
            return None;
        }
        Some(Self {
            id: id.into(),
            name: v["name"].as_str()?.into(),
            port,
            dataset: v["dataset"].as_str()?.into(),
            running: v["status"] == "running",
        })
    }
    fn grant(&self, domain: &str) -> Grant {
        Grant {
            port: self.port,
            dataset: self.dataset.clone(),
            domain: domain.into(),
        }
    }
}
async fn inventory(state: &AppState) -> Result<Vec<App>> {
    let apps = state.system.query("apps").await?;
    Ok(apps["installed"]
        .as_array()
        .ok_or_else(|| Error::internal("app inventory unavailable"))?
        .iter()
        .filter_map(App::parse)
        .collect())
}
#[derive(Default)]
pub(super) struct Runtime {
    bird: netbird::Node,
    daemon: Option<Child>,
    cached: Option<(std::time::Instant, Value)>,
    serving: BTreeMap<u16, Child>,
}
fn running(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(None))
}
fn cli(dir: &Path) -> Command {
    let mut cmd = Command::new("/usr/bin/tailscale");
    cmd.env_clear()
        .arg(format!("--socket={}/node.sock", dir.display()))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}
async fn status(dir: &Path) -> Option<Value> {
    let out = tokio::time::timeout(
        Duration::from_secs(3),
        cli(dir)
            .args(["status", "--json"])
            .stdout(Stdio::piped())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    serde_json::from_slice(&out.stdout).ok()
}
const DEFAULT_CONTROL: &str = "https://login.tailscale.com";

fn control_origin(raw: &str) -> Result<Option<String>> {
    Ok(Some(https_origin(raw)?).filter(|s| s != DEFAULT_CONTROL))
}

fn https_origin(raw: &str) -> Result<String> {
    let bad = || {
        Error::bad_request(
            "request-invalid",
            "Choose an HTTPS control server without credentials, path, query or fragment.",
        )
    };
    let url = url::Url::parse(raw).map_err(|_| bad())?;
    if !raw.starts_with("https://")
        || raw.chars().any(|c| c.is_whitespace() || c == '\\')
        || raw[8..]
            .strip_suffix('/')
            .unwrap_or(&raw[8..])
            .contains(['/', '@'])
        || !matches!(url.host(), Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)))
            && !url.domain().is_some_and(dns_name)
        || url.port() == Some(0)
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad());
    }
    let origin = url.origin().ascii_serialization();
    Ok(origin)
}

fn login_url<'a>(node: &'a Value, control: Option<&str>) -> Option<&'a str> {
    let raw = node["AuthURL"].as_str()?;
    let url = url::Url::parse(raw).ok()?;
    (url.scheme() == "https"
        && url.origin().ascii_serialization() == control.unwrap_or(DEFAULT_CONTROL)
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(raw)
}

fn peers(node: &Value) -> (usize, Vec<Value>) {
    let Some(map) = node["Peer"].as_object() else {
        return (0, vec![]);
    };
    let mut list = Vec::new();
    for online in [true, false] {
        for peer in map
            .values()
            .filter(|p| (p["Online"] == true) == online)
            .take(12 - list.len())
        {
            let name = peer["HostName"]
                .as_str()
                .filter(|s| !s.is_empty())
                .or_else(|| peer["DNSName"].as_str())
                .unwrap_or_default()
                .trim_end_matches('.');
            let seen = peer["LastSeen"]
                .as_str()
                .filter(|t| !t.starts_with("0001-"));
            list.push(
                json!({"name":name,"os":peer["OS"].as_str(),"online":online,"lastSeen":seen}),
            );
        }
    }
    (map.len(), list)
}

impl Runtime {
    async fn cached_status(&mut self, dir: &Path) -> Value {
        if let Some((at, node)) = &self.cached
            && at.elapsed() < Duration::from_secs(5)
        {
            return node.clone();
        }
        let node = status(dir).await.unwrap_or_default();
        self.cached = Some((std::time::Instant::now(), node.clone()));
        node
    }
    fn change_routes(
        state: &AppState,
        domain: Option<&str>,
        ports: std::collections::HashMap<String, u16>,
    ) {
        if let Some(certs) = state.certificates.as_ref() {
            let mut routes = certs.apps.write().expect("app routes");
            if let Some(d) = domain {
                routes.domains.insert(d.into());
            }
            routes.ports = ports;
        }
    }
    pub(super) fn change_domain(
        &mut self,
        state: &AppState,
        svc: &Service,
        c: Option<&Config>,
    ) -> Result<()> {
        let mut policy = Policy::load(svc)?;
        let domain = c.filter(|c| c.wildcard).map(|c| c.domain.as_str());
        policy
            .public
            .retain(|_, g| Some(g.domain.as_str()) == domain);
        policy.save(svc)?;
        if let Some(certs) = state.certificates.as_ref() {
            let mut routes = certs.apps.write().expect("app routes");
            if let Some(domain) = domain {
                routes.domains.insert(domain.to_owned());
            }
            routes.ports.retain(|name, _| {
                name.split_once('.').is_some_and(|(id, parent)| {
                    Some(parent) == domain && policy.public.contains_key(id)
                })
            });
        }
        Ok(())
    }
    fn start(&mut self, dir: &Path, control: Option<&str>) -> Result<()> {
        if self.daemon.as_mut().is_some_and(running) {
            return Ok(());
        }
        self.serving.clear();
        crate::prepare_private_dir(dir)?;
        let mut cmd = Command::new("/usr/lib/enzimos-server/enzimos-tailnet");
        cmd.env_clear()
            .arg(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        self.cached = None;
        if let Some(url) = control {
            cmd.env("TS_CONTROL_URL", url);
        }
        self.daemon = Some(cmd.spawn().map_err(Error::internal)?);
        Ok(())
    }
    async fn connect(&mut self, dir: &Path, control: Option<&str>) -> Result<()> {
        self.stop().await;
        self.start(dir, control)
    }
    async fn stop(&mut self) {
        self.cached = None;
        self.serving.clear();
        if let Some(mut child) = self.daemon.take() {
            let _ = child.kill().await;
        }
    }
    async fn serve(&mut self, dir: &Path, ports: &[u16]) -> Result<()> {
        // Foreground Serve sessions disappear when their client exits, including
        // after a crash. Never persist a bare port in the daemon's state.
        self.serving.retain(|_, child| running(child));
        for port in self.serving.keys().copied().collect::<Vec<_>>() {
            if !ports.contains(&port)
                && let Some(mut child) = self.serving.remove(&port)
            {
                let _ = child.kill().await;
            }
        }
        for &port in ports {
            if let std::collections::btree_map::Entry::Vacant(slot) = self.serving.entry(port) {
                let child = spawn_serve(dir, port)?;
                slot.insert(child);
            }
        }
        Ok(())
    }
    async fn apply(
        &mut self,
        state: &AppState,
        svc: &Service,
        mut policy: Policy,
        apps: &[App],
    ) -> Result<Value> {
        let c = svc.load(&state.sealer)?.config.filter(|c| c.wildcard);
        let domain = c.as_ref().map(|c| c.domain.as_str());
        let dir = policy.dir(svc);
        let before = policy.public.len() + policy.tailnet.len() + policy.netbird.len();
        policy.public.retain(|id, g| {
            domain == Some(&g.domain)
                && apps.iter().any(|a| &a.id == id && a.grant(&g.domain) == *g)
        });
        policy
            .tailnet
            .retain(|id, g| apps.iter().any(|a| &a.id == id && a.grant("") == *g));
        policy.netbird.retain(|id, g| {
            policy.management.is_some() && apps.iter().any(|a| &a.id == id && a.grant("") == *g)
        });
        let mut bird_ports = Vec::new();
        let mut ports = std::collections::HashMap::new();
        let mut tail = Vec::new();
        let mut rows = Vec::new();
        for a in apps {
            let public = policy.public.contains_key(&a.id);
            let private = policy.tailnet.contains_key(&a.id);
            let bird = policy.netbird.contains_key(&a.id);
            if a.running {
                if bird {
                    bird_ports.push(a.port);
                }
                if public && let Some(d) = domain {
                    ports.insert(format!("{}.{d}", a.id), a.port);
                }
                if private {
                    tail.push(a.port)
                }
            }
            rows.push(json!({
                "id": a.id, "name": a.name, "running": a.running, "port": a.port,
                "public": public, "tailnet": private,"netbird":bird
            }));
        }

        let mut node = Value::Null;
        if policy.enabled {
            self.start(&dir, policy.control.as_deref())?;
            node = self.cached_status(&dir).await;
            if node["BackendState"] != "Running" {
                tail.clear()
            }
            self.serve(&dir, &tail).await?;
        } else {
            self.stop().await
        }
        if before != policy.public.len() + policy.tailnet.len() + policy.netbird.len() {
            policy.save(svc)?
        }
        Self::change_routes(state, domain, ports);
        let mut bird = self
            .bird
            .reconcile(state, svc, policy.management.as_deref(), bird_ports)
            .await;
        if !bird.is_null() {
            bird["retryable"] = json!(self.bird.can_retry() && policy.netbird.is_empty());
        }
        let login = login_url(&node, policy.control.as_deref());
        let (count, peers) = peers(&node);
        let qr = login.and_then(|url| crate::auth::qr_svg(url).ok());
        Ok(json!({
            "apps": rows,"netbird":bird, "domain": domain, "enabled": policy.enabled,
            "status": node["BackendState"], "ip": node["TailscaleIPs"][0],
            "login": login, "qr": qr,"peerCount":count,"peers":peers,
            "controlUrl":policy.control.as_deref().unwrap_or(DEFAULT_CONTROL)
        }))
    }
}
async fn reconcile(state: &AppState, interactive: bool) -> Result<Value> {
    let svc = service(state)?;
    let mut runtime = svc.remote.lock().await;
    let result = async {
        let policy = Policy::load(svc)?;
        if !interactive
            && !policy.enabled
            && policy.management.is_none()
            && policy.public.is_empty()
        {
            Runtime::change_routes(state, None, Default::default());
            runtime.stop().await;
            return Ok(Value::Null);
        }
        let apps = tokio::time::timeout(Duration::from_secs(12), inventory(state))
            .await
            .map_err(|_| Error::internal("app inventory timeout"))??;
        runtime.apply(state, svc, policy, &apps).await
    }
    .await;
    if result.is_err() {
        Runtime::change_routes(state, None, Default::default());
        runtime.stop().await;
        runtime.bird = Default::default();
    }
    result
}
pub(super) fn spawn(state: AppState) {
    tokio::spawn(async move {
        loop {
            if reconcile(&state, false).await.is_err() {
                tracing::warn!("app access refresh failed");
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
async fn read(State(state): State<AppState>, _: Admin) -> Result<Json<Value>> {
    reconcile(&state, true).await.map(Json)
}
fn spawn_serve(dir: &Path, port: u16) -> Result<Child> {
    cli(dir)
        .args([
            "serve",
            "--yes",
            &format!("--tcp={port}"),
            &format!("tcp://127.0.0.1:{port}"),
        ])
        .spawn()
        .map_err(Error::internal)
}

async fn ready(dir: &Path, port: u16, child: &mut Child) -> Result<()> {
    let key = port.to_string();
    let target = format!("127.0.0.1:{port}");
    let wait = async {
        while running(child) {
            let out = cli(dir)
                .args(["serve", "status", "--json"])
                .stdout(Stdio::piped())
                .output()
                .await
                .map_err(Error::internal)?;
            if out.status.success()
                && let Ok(v) = serde_json::from_slice::<Value>(&out.stdout)
                && v["Foreground"].as_object().is_some_and(|sessions| {
                    sessions
                        .values()
                        .any(|session| session["TCP"][&key]["TCPForward"] == target)
                })
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(Error::internal("tailnet listener failed"))
    };
    tokio::time::timeout(Duration::from_secs(4), wait)
        .await
        .map_err(|_| Error::internal("tailnet listener timeout"))?
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Exposure {
    Netbird,
    Home,
    Tailnet,
    Public,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum Change {
    Netbird {
        enabled: bool,
        #[serde(rename = "managementUrl")]
        management: Option<String>,
        #[serde(rename = "setupKey")]
        key: Option<String>,
    },
    Tailscale {
        enabled: bool,
        #[serde(rename = "controlUrl")]
        control: Option<String>,
    },
    Exposure {
        app: String,
        exposure: Exposure,
    },
    Public {
        app: String,
        enabled: bool,
    },
    Tailnet {
        app: String,
        enabled: bool,
    },
}

async fn save_exposure(
    svc: &Service,
    old: &Policy,
    next: &Policy,
    node: &mut netbird::Node,
    staged: Option<u16>,
) -> Result<()> {
    let Some(port) = staged else {
        return next.save(svc);
    };
    if let Err(e) = next.save(svc) {
        let _ = node.finish(port, false).await;
        return Err(e);
    }
    // A cancelled request must also restore the old grant if the helper has
    // not yet acknowledged the commit.
    struct Rollback<'a> {
        svc: &'a Service,
        previous: Option<&'a Policy>,
    }
    impl Drop for Rollback<'_> {
        fn drop(&mut self) {
            if let Some(old) = self.previous
                && old.save(self.svc).is_err()
            {
                tracing::error!("failed to restore app access policy");
            }
        }
    }
    let mut rollback = Rollback {
        svc,
        previous: Some(old),
    };
    node.finish(port, true).await?;
    rollback.previous = None;
    Ok(())
}

async fn update(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(change): Json<Change>,
) -> Result<StatusCode> {
    let svc = service(&state)?;
    let mut runtime = svc.remote.lock().await;
    let mut policy = Policy::load(svc)?;
    let dir = policy.dir(svc);
    let bad = || {
        Error::bad_request(
            "request-invalid",
            "Choose a running web app and enable its access method first.",
        )
    };
    let enabled = match change {
        Change::Netbird {
            enabled,
            management,
            key,
        } => {
            if enabled {
                let origin = https_origin(management.as_deref().unwrap_or(netbird::CLOUD))?;
                let key = key.as_deref().unwrap_or_default();
                if key.len() > 512
                    || key.chars().any(|c| c.is_control() || c.is_whitespace())
                    || (policy.management.is_some()
                        && (!runtime.bird.can_retry() || !policy.netbird.is_empty()))
                {
                    return Err(bad());
                }
                if let Some(previous) = &policy.management {
                    runtime.bird.stop().await?;
                    netbird::remove_profile(svc, previous)?;
                }
                let mut node = netbird::Node::start(svc, &origin, Some(key)).await?;
                policy.management = Some(origin.clone());
                if let Err(e) = policy.save(svc) {
                    node.stop().await?;
                    netbird::remove_profile(svc, &origin)?;
                    return Err(e);
                }
                runtime.bird = node;
            } else if let Some(origin) = policy.management.take() {
                runtime.bird.stop().await?;
                policy.netbird.clear();
                policy.save(svc)?;
                netbird::remove_profile(svc, &origin)?;
                netbird::disconnected(&state).await;
            }
            enabled
        }
        Change::Tailscale { enabled, control } => {
            if enabled {
                let origin = control
                    .as_deref()
                    .map(control_origin)
                    .transpose()?
                    .unwrap_or_else(|| policy.control.clone());
                if policy.enabled
                    && (origin != policy.control
                        || status(&dir)
                            .await
                            .is_some_and(|n| n["BackendState"] == "Running"))
                {
                    return Err(bad());
                }
                policy.control = origin;
                runtime
                    .connect(&policy.dir(svc), policy.control.as_deref())
                    .await?;
            } else {
                if policy.enabled
                    && !matches!(
                        tokio::time::timeout(Duration::from_secs(4),cli(&dir).arg("logout").status()).await,
                        Ok(Ok(exit)) if exit.success()
                    )
                {
                    return Err(Error::bad_request(
                        "logout-failed",
                        "Could not sign out of the current tailnet. Retry before changing servers.",
                    ));
                }
                policy.tailnet.clear();
            }
            policy.enabled = enabled;
            if let Err(e) = policy.save(svc) {
                if enabled {
                    runtime.stop().await;
                }
                return Err(e);
            }
            if !enabled {
                runtime.stop().await;
            }
            enabled
        }
        action => {
            let (id, public, tailnet, bird) = match action {
                Change::Exposure { app, exposure } => (
                    app,
                    Some(exposure == Exposure::Public),
                    Some(exposure == Exposure::Tailnet),
                    exposure == Exposure::Netbird,
                ),
                Change::Public { app, enabled } => (app, Some(enabled), None, false),
                Change::Tailnet { app, enabled } => (app, None, Some(enabled), false),
                _ => unreachable!(),
            };
            let enabled = public == Some(true) || tailnet == Some(true) || bird;
            let previous = policy.clone();
            let old_bird = policy.netbird.get(&id).map(|g| g.port);
            if enabled || (public.is_some() && tailnet.is_some()) {
                policy.netbird.remove(&id);
            }
            let old_port = policy.tailnet.get(&id).map(|g| g.port);
            if public == Some(false) {
                policy.public.remove(&id);
            }
            if tailnet == Some(false) {
                policy.tailnet.remove(&id);
            }
            let mut staged = None;
            let mut staged_bird = None;
            if enabled {
                let app = inventory(&state)
                    .await?
                    .into_iter()
                    .find(|a| a.id == id && a.running)
                    .ok_or_else(bad)?;
                if bird {
                    if policy.management.is_none() {
                        return Err(bad());
                    }
                    if runtime.bird.stage(app.port).await? {
                        staged_bird = Some(app.port);
                    }
                    policy.netbird.insert(id.clone(), app.grant(""));
                } else if public == Some(true) {
                    let domain = svc
                        .load(&state.sealer)?
                        .config
                        .filter(|c| c.wildcard)
                        .ok_or_else(bad)?
                        .domain;
                    if !state.certificates.as_ref().is_some_and(|certs| {
                        certs
                            .public
                            .read()
                            .expect("certificate lock")
                            .as_ref()
                            .is_some_and(|p| p.covers_apps(&domain))
                    }) {
                        return Err(Error::bad_request(
                            "certificate-required",
                            "Wait for a valid wildcard certificate for this domain before making the app public.",
                        ));
                    }
                    policy.public.insert(id.clone(), app.grant(&domain));
                } else {
                    if !policy.enabled
                        || !status(&dir)
                            .await
                            .is_some_and(|n| n["BackendState"] == "Running")
                    {
                        return Err(bad());
                    }
                    if !runtime.serving.get_mut(&app.port).is_some_and(running) {
                        let mut child = spawn_serve(&dir, app.port)?;
                        ready(&dir, app.port, &mut child).await?;
                        staged = Some((app.port, child));
                    }
                    policy.tailnet.insert(id.clone(), app.grant(""));
                }
            }
            save_exposure(svc, &previous, &policy, &mut runtime.bird, staged_bird).await?;
            if let Some((port, child)) = staged {
                runtime.serving.insert(port, child);
            }
            if let Some(port) = old_port
                && !policy.tailnet.values().any(|g| g.port == port)
            {
                runtime.serving.remove(&port);
            }
            if public.is_some()
                && let Some(certs) = state.certificates.as_ref()
            {
                let mut routes = certs.apps.write().expect("app routes");
                routes
                    .ports
                    .retain(|name, _| !name.split_once('.').is_some_and(|(label, _)| label == id));
                if let Some(g) = policy.public.get(&id) {
                    routes.domains.insert(g.domain.clone());
                    routes.ports.insert(format!("{id}.{}", g.domain), g.port);
                }
            }
            if let Some(port) = old_bird
                && !policy.netbird.values().any(|g| g.port == port)
            {
                runtime.bird.withdraw(port).await;
            }
            enabled
        }
    };
    drop(runtime);
    audit(
        &state,
        Some(admin.account.name),
        if enabled {
            "app-access-enable"
        } else {
            "app-access-disable"
        },
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_is_bound_to_the_selected_origin() {
        for raw in [
            "http://ctrl.example",
            "https://user@ctrl.example",
            "https://bad_host",
            "https://ctrl.example/path",
            "https://ctrl.example?key=secret",
            "https://ctrl.example:0",
            "https:///ctrl.example",
        ] {
            assert!(control_origin(raw).is_err());
        }
        let custom = control_origin("https://CTRL.example:8443/").unwrap();
        let node = json!({"AuthURL":"https://ctrl.example:8443/register/a"});
        assert!(login_url(&node, custom.as_deref()).is_some());
        assert!(login_url(&node, None).is_none());
        assert!(login_url(&node, Some("https://ctrl.example")).is_none());
        assert_eq!(control_origin(DEFAULT_CONTROL).unwrap(), None);
    }

    #[test]
    fn peer_summary_limits_fields_and_prioritizes_online_devices() {
        let mut node = json!({"Peer":{}});
        for i in 0..15 {
            node["Peer"][i.to_string()] =
                json!({"HostName":"away","Online":false,"LastSeen":"0001-01-01T00:00:00Z"});
        }
        node["Peer"]["z"] =
            json!({"DNSName":"desk.example.","OS":"linux","Online":true,"Key":"private"});
        let (count, rows) = peers(&node);
        assert_eq!((count, rows.len()), (16, 12));
        assert_eq!(
            rows[0],
            json!({"name":"desk.example","os":"linux","online":true,"lastSeen":null})
        );
        assert!(rows[1]["lastSeen"].is_null());
    }
    #[tokio::test]
    async fn public_grants_require_admin_csrf_and_current_inventory() {
        use crate::{auth::COOKIE, store};
        use axum::{body::Body, http::Request};
        use sha2::{Digest, Sha256};
        use tower::ServiceExt;
        let dir = tempfile::tempdir().unwrap();
        let system = Arc::new(crate::system::FixedSystem::default());
        let mut state = AppState::for_tests(None).0.with_system(system.clone());
        let svc = Arc::new(Service::new(dir.path().join("acme"), false));
        state.trusted = Some(svc.clone());
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec![
            "box.example.com".into(),
            "*.box.example.com".into(),
        ])
        .unwrap()
        .self_signed(&key)
        .unwrap();
        let key =
            serve::certified_key(cert.pem().as_bytes(), key.serialize_pem().as_bytes()).unwrap();
        let certs = Arc::new(serve::Certificates::new(key.clone()));
        state = state.with_certificates(certs.clone());
        let mut c = super::super::tests::config();
        c.method = "cloudflare".into();
        c.secret = "test".into();
        c.wildcard = true;
        svc.save(
            &state.sealer,
            &Record {
                config: Some(c),
                ..Default::default()
            },
        )
        .unwrap();
        let now = state.now();
        state
            .store
            .run(move |db| {
                use enzimos_server_protocol::Role;
                for (name, role) in [("owner", Role::Admin), ("member", Role::Member)] {
                    let id = store::insert_account(db, name, role, "unusable", now)?;
                    store::insert_session(
                        db,
                        &Sha256::digest(name.as_bytes()).into(),
                        id,
                        "csrf",
                        now,
                        "local",
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let mut policy = Policy {
            enabled: true,
            ..Default::default()
        };
        policy.save(&svc).unwrap();
        let logout = Request::post("/api/v1/settings/app-access")
            .header("Host", "localhost")
            .header("Cookie", format!("{COOKIE}=owner"))
            .header("X-CSRF-Token", "csrf")
            .header("Content-Type", "application/json")
            .body(Body::from(r#"{"action":"tailscale","enabled":false}"#))
            .unwrap();
        assert_eq!(
            crate::router(state.clone())
                .oneshot(logout)
                .await
                .unwrap()
                .status(),
            400
        );
        assert!(Policy::load(&svc).unwrap().enabled);
        policy.enabled = false;
        policy.save(&svc).unwrap();
        let change = |name: &str, csrf: &str, app: &str, enabled: bool| {
            let req = Request::post("/api/v1/settings/app-access")
                .header("Host", "localhost")
                .header("Cookie", format!("{COOKIE}={name}"))
                .header("X-CSRF-Token", csrf)
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"action":"public","app":app,"enabled":enabled}).to_string(),
                ))
                .unwrap();
            let router = crate::router(state.clone());
            async move { router.oneshot(req).await.unwrap().status() }
        };
        let row = json!({"id":"demo","name":"Demo","dataset":"A","webPort":9000,"webUrl":"https://tower-demo.local","status":"running"});
        system.set("apps", json!({"installed":[row]}));
        assert_eq!(change("member", "csrf", "demo", true).await, 403);
        assert_eq!(change("owner", "wrong", "demo", true).await, 403);
        assert_eq!(change("owner", "csrf", "unknown", true).await, 400);
        assert_eq!(change("owner", "csrf", "demo", true).await, 400);
        assert!(Policy::load(&svc).unwrap().public.is_empty());
        let install = |domain: &str, wildcard: bool, until: i64| {
            *certs.public.write().unwrap() = Some(Public {
                name: domain.into(),
                wildcard,
                from: super::now() - 60,
                until,
                key: Arc::new(key.clone()),
            });
        };
        install("box.example.com", true, super::now() + 600);
        assert_eq!(change("owner", "csrf", "demo", true).await, 204);
        assert_eq!(
            Policy::load(&svc).unwrap().public["demo"].domain,
            "box.example.com"
        );
        let expose = |mode: &str| {
            let req = Request::post("/api/v1/settings/app-access")
                .header("Host", "localhost")
                .header("Cookie", format!("{COOKIE}=owner"))
                .header("X-CSRF-Token", "csrf")
                .header("Content-Type", "application/json")
                .body(Body::from(
                    json!({"action":"exposure","app":"demo","exposure":mode}).to_string(),
                ))
                .unwrap();
            let router = crate::router(state.clone());
            async move { router.oneshot(req).await.unwrap().status() }
        };
        assert_eq!(expose("netbird").await, 400);
        assert_eq!(expose("tailnet").await, 400);
        assert!(Policy::load(&svc).unwrap().public.contains_key("demo"));
        let mut policy = Policy::load(&svc).unwrap();
        policy
            .tailnet
            .insert("demo".into(), policy.public.remove("demo").unwrap());
        policy.save(&svc).unwrap();
        for (domain, wildcard, until) in [
            ("other.example.com", true, super::now() + 600),
            ("box.example.com", false, super::now() + 600),
            ("box.example.com", true, super::now()),
        ] {
            install(domain, wildcard, until);
            assert_eq!(expose("public").await, 400);
            assert!(Policy::load(&svc).unwrap().tailnet.contains_key("demo"));
        }
        install("box.example.com", true, super::now() + 600);
        let blocked = svc.dir.join("app-access.tmp");
        fs::create_dir(&blocked).unwrap();
        assert_eq!(expose("public").await, 500);
        assert!(Policy::load(&svc).unwrap().tailnet.contains_key("demo"));
        fs::remove_dir(blocked).unwrap();
        assert_eq!(expose("public").await, 204);
        let policy = Policy::load(&svc).unwrap();
        assert!(policy.public.contains_key("demo") && policy.tailnet.is_empty());
        assert_eq!(expose("home").await, 204);
        assert!(Policy::load(&svc).unwrap().public.is_empty());
        assert_eq!(change("owner", "csrf", "demo", false).await, 204);
        assert!(Policy::load(&svc).unwrap().public.is_empty());
        assert_eq!(change("owner", "csrf", "demo", true).await, 204);
        system.set("apps", json!({"installed":[]}));
        reconcile(&state, false).await.unwrap();
        assert!(Policy::load(&svc).unwrap().public.is_empty());
    }
    #[tokio::test]
    async fn grants_follow_the_installed_endpoint_only() {
        let d = tempfile::tempdir().unwrap();
        let svc = Service::new(d.path().join("acme"), false);
        let state = AppState::for_tests(None).0;
        let mut policy = Policy::load(&svc).unwrap();
        assert!(!policy.enabled && policy.tailnet.is_empty() && policy.public.is_empty());
        let mut app=App::parse(&json!({"id":"demo","name":"Demo","dataset":"A","webPort":9000,"webUrl":"https://tower-demo.local","status":"running"})).unwrap();
        policy.netbird.insert(app.id.clone(), app.grant(""));
        policy.tailnet.insert(app.id.clone(), app.grant(""));
        policy.save(&svc).unwrap();
        app.port += 1;
        Runtime::default()
            .apply(&state, &svc, policy, &[app])
            .await
            .unwrap();
        assert!(Policy::load(&svc).unwrap().tailnet.is_empty());
        assert!(Policy::load(&svc).unwrap().netbird.is_empty());
        assert!(
            login_url(
                &json!({"AuthURL":"https://login.tailscale.com.evil.example/a"}),
                None
            )
            .is_none()
        );
    }
    #[tokio::test]
    #[ignore = "requires isolated Headscale and native clients"]
    async fn headscale_login_and_serve() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("ts");
        let mut rt = Runtime::default();
        rt.connect(&dir, Some("https://127.0.0.1:8080"))
            .await
            .unwrap();
        async fn register(dir: &Path) -> Value {
            let wait = |expected: &'static str| {
                let dir = dir.to_owned();
                async move {
                    for _ in 0..80 {
                        if let Some(node) = status(&dir).await
                            && node["BackendState"] == expected
                            && (expected != "NeedsLogin"
                                || login_url(&node, Some("https://127.0.0.1:8080")).is_some())
                        {
                            return node;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    panic!("expected {expected}")
                }
            };
            let node = wait("NeedsLogin").await;
            let url = login_url(&node, Some("https://127.0.0.1:8080")).unwrap();
            assert!(crate::auth::qr_svg(url).is_ok());
            let id = url.rsplit('/').next().unwrap();
            assert!(
                Command::new("/headscale")
                    .args([
                        "-c",
                        "/head.yaml",
                        "auth",
                        "register",
                        "--auth-id",
                        id,
                        "--user",
                        "owner"
                    ])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let node = wait("Running").await;
            assert!(node["TailscaleIPs"][0].is_string());
            node
        }
        let node = register(&dir).await;
        let ip = node["TailscaleIPs"][0].as_str().unwrap();
        let other = d.path().join("peer");
        let mut peer = Runtime::default();
        peer.connect(&other, Some("https://127.0.0.1:8080"))
            .await
            .unwrap();
        register(&other).await;
        let backend = tokio::net::TcpListener::bind("127.0.0.1:18443")
            .await
            .unwrap();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Ok((mut stream, _)) = backend.accept().await {
                let _ = stream.write_all(b"app-data").await;
            }
        });
        let reaches = || async {
            use tokio::io::AsyncReadExt;
            let mut child = cli(&other)
                .args(["nc", ip, "18443"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut buf = [0; 8];
            let read = child.stdout.as_mut().unwrap().read_exact(&mut buf);
            matches!(
                tokio::time::timeout(Duration::from_secs(6), read).await,
                Ok(Ok(_))
            ) && &buf == b"app-data"
        };
        println!("HEADSCALE_LOGIN_OK");
        let configured = || async {
            let out = cli(&dir)
                .args(["serve", "status", "--json"])
                .stdout(Stdio::piped())
                .output()
                .await
                .unwrap();
            String::from_utf8_lossy(&out.stdout).contains("127.0.0.1:18443")
        };
        assert!(!configured().await);
        assert!(!reaches().await);
        for ports in [&[18443][..], &[][..]] {
            rt.serve(&dir, ports).await.unwrap();
            for _ in 0..24 {
                if configured().await != ports.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            assert_ne!(configured().await, ports.is_empty());
            assert_eq!(reaches().await, !ports.is_empty());
        }
        peer.stop().await;
        rt.stop().await;
        println!("TAILNET_SERVE_AND_WITHDRAW_OK");
    }
}
