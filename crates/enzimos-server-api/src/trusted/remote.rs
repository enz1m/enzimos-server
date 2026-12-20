use super::*;
use std::collections::BTreeMap;
use tokio::process::Child;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/settings/app-access", get(read).post(update))
}

#[derive(Default, Serialize, Deserialize, Clone)]
struct Policy {
    enabled: bool,
    public: BTreeMap<String, Grant>,
    tailnet: BTreeMap<String, Grant>,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Grant {
    port: u16,
    dataset: String,
    domain: String,
}
impl Policy {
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
    daemon: Option<Child>,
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
fn login_url(node: &Value) -> Option<&str> {
    let raw = node["AuthURL"].as_str()?;
    let url = url::Url::parse(raw).ok()?;
    #[cfg(test)]
    if raw.starts_with("https://127.0.0.1:8080/register/") {
        return Some(raw);
    }
    (url.scheme() == "https"
        && url.host_str() == Some("login.tailscale.com")
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(raw)
}
impl Runtime {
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
    fn start(&mut self, dir: &Path) -> Result<()> {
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
        #[cfg(test)]
        cmd.env("TS_CONTROL_URL", "https://127.0.0.1:8080");
        self.daemon = Some(cmd.spawn().map_err(Error::internal)?);
        Ok(())
    }
    async fn connect(&mut self, dir: &Path) -> Result<()> {
        self.stop().await;
        self.start(dir)
    }
    async fn stop(&mut self) {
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
                let child = cli(dir)
                    .args([
                        "serve",
                        "--yes",
                        &format!("--tcp={port}"),
                        &format!("tcp://127.0.0.1:{port}"),
                    ])
                    .spawn()
                    .map_err(Error::internal)?;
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
        let dir = svc.dir.join("tailscale");
        let before = policy.public.len() + policy.tailnet.len();
        policy.public.retain(|id, g| {
            domain == Some(&g.domain)
                && apps.iter().any(|a| &a.id == id && a.grant(&g.domain) == *g)
        });
        policy
            .tailnet
            .retain(|id, g| apps.iter().any(|a| &a.id == id && a.grant("") == *g));
        let mut ports = std::collections::HashMap::new();
        let mut tail = Vec::new();
        let mut rows = Vec::new();
        for a in apps {
            let public = policy.public.contains_key(&a.id);
            let private = policy.tailnet.contains_key(&a.id);
            if a.running {
                if public && let Some(d) = domain {
                    ports.insert(format!("{}.{d}", a.id), a.port);
                }
                if private {
                    tail.push(a.port)
                }
            }
            rows.push(json!({
                "id": a.id, "name": a.name, "running": a.running, "port": a.port,
                "public": public, "tailnet": private
            }));
        }
        Self::change_routes(state, domain, ports);
        let mut node = Value::Null;
        if policy.enabled {
            self.start(&dir)?;
            node = status(&dir).await.unwrap_or_default();
            if node["BackendState"] != "Running" {
                tail.clear()
            }
            self.serve(&dir, &tail).await?;
        } else {
            self.stop().await
        }
        if before != policy.public.len() + policy.tailnet.len() {
            policy.save(svc)?
        }
        let login = login_url(&node);
        let qr = login.and_then(|url| crate::auth::qr_svg(url).ok());
        Ok(json!({
            "apps": rows, "domain": domain, "enabled": policy.enabled,
            "status": node["BackendState"], "ip": node["TailscaleIPs"][0],
            "login": login, "qr": qr
        }))
    }
}
async fn reconcile(state: &AppState, interactive: bool) -> Result<Value> {
    let svc = service(state)?;
    let mut runtime = svc.remote.lock().await;
    let result = async {
        let policy = Policy::load(svc)?;
        if !interactive && !policy.enabled && policy.public.is_empty() {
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
#[derive(Deserialize)]
struct Change {
    action: String,
    app: Option<String>,
    enabled: bool,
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
    let dir = svc.dir.join("tailscale");
    let bad = || {
        Error::bad_request(
            "request-invalid",
            "Choose a running web app and enable its access method first.",
        )
    };
    match change.action.as_str() {
        "tailscale" => {
            if change.enabled
                && policy.enabled
                && status(&dir)
                    .await
                    .is_some_and(|n| n["BackendState"] == "Running")
            {
                return Err(bad());
            }
            policy.enabled = change.enabled;
            if !change.enabled {
                policy.tailnet.clear();
            }
        }
        "public" | "tailnet" => {
            let id = change.app.as_ref().ok_or_else(bad)?;
            let public = change.action == "public";
            let map = if public {
                &mut policy.public
            } else {
                &mut policy.tailnet
            };
            if change.enabled {
                let domain = if public {
                    svc.load(&state.sealer)?
                        .config
                        .filter(|c| c.wildcard)
                        .ok_or_else(bad)?
                        .domain
                } else if policy.enabled
                    && status(&dir)
                        .await
                        .is_some_and(|n| n["BackendState"] == "Running")
                {
                    String::new()
                } else {
                    return Err(bad());
                };
                let app = inventory(&state)
                    .await?
                    .into_iter()
                    .find(|a| a.id == *id && a.running)
                    .ok_or_else(bad)?;
                map.insert(id.clone(), app.grant(&domain));
            } else {
                map.remove(id);
            }
        }
        _ => return Err(bad()),
    }
    policy.save(svc)?;
    if !change.enabled
        && change.action == "public"
        && let Some(certs) = state.certificates.as_ref()
    {
        let mut routes = certs.apps.write().expect("app routes");
        routes.ports.retain(|name, _| {
            name.split_once('.')
                .is_some_and(|(id, _)| policy.public.contains_key(id))
        });
    }
    if !change.enabled && change.action == "tailnet" {
        runtime
            .serving
            .retain(|port, _| policy.tailnet.values().any(|g| g.port == *port));
    }
    if change.action == "tailscale" {
        if change.enabled {
            runtime.connect(&dir).await?
        } else {
            runtime.serving.clear();
            let _ = tokio::time::timeout(Duration::from_secs(4), cli(&dir).arg("logout").status())
                .await;
            runtime.stop().await;
        }
    }
    drop(runtime);
    let _ = reconcile(&state, true).await?;
    audit(
        &state,
        Some(admin.account.name),
        if change.enabled {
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
        let change = |name: &str, csrf: &str, app: &str, enabled: bool| {
            let req = Request::post("/api/v1/settings/app-access")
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
        assert!(Policy::load(&svc).unwrap().public.is_empty());
        assert_eq!(change("owner", "csrf", "demo", true).await, 204);
        assert_eq!(
            Policy::load(&svc).unwrap().public["demo"].domain,
            "box.example.com"
        );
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
        policy.tailnet.insert(app.id.clone(), app.grant(""));
        policy.save(&svc).unwrap();
        app.port += 1;
        Runtime::default()
            .apply(&state, &svc, policy, &[app])
            .await
            .unwrap();
        assert!(Policy::load(&svc).unwrap().tailnet.is_empty());
        assert!(
            login_url(&json!({"AuthURL":"https://login.tailscale.com.evil.example/a"})).is_none()
        );
    }
    #[tokio::test]
    #[ignore = "requires isolated Headscale and native clients"]
    async fn headscale_login_and_serve() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("ts");
        let mut rt = Runtime::default();
        rt.connect(&dir).await.unwrap();
        async fn register(dir: &Path) -> Value {
            let wait = |expected: &'static str| {
                let dir = dir.to_owned();
                async move {
                    for _ in 0..80 {
                        if let Some(node) = status(&dir).await
                            && node["BackendState"] == expected
                            && (expected != "NeedsLogin" || login_url(&node).is_some())
                        {
                            return node;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    panic!("expected {expected}")
                }
            };
            let node = wait("NeedsLogin").await;
            let url = login_url(&node).unwrap();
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
        peer.connect(&other).await.unwrap();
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
