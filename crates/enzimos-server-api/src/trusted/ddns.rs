use super::*;
use std::net::Ipv4Addr;
use tokio::io::AsyncWriteExt;

#[derive(Clone, Default, Deserialize, Serialize)]
pub(super) struct Status {
    address: Option<Ipv4Addr>,
    failed: bool,
    checked: i64,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(10)))
        .build()
        .into()
}
fn external() -> Option<Ipv4Addr> {
    let ip = agent()
        .get("https://api.ipify.org")
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(64)
        .read_to_string()
        .ok()?
        .trim()
        .parse::<Ipv4Addr>()
        .ok()?;
    crate::vms::public_ip(ip.into()).then_some(ip)
}

fn cloudflare(c: &Config, ip: Ipv4Addr, base: &str, http: ureq::Agent) -> Option<()> {
    let auth = format!("Bearer {}", c.secret);
    let decode = |mut r: ureq::http::Response<ureq::Body>| {
        if !r.status().is_success() {
            return None;
        }
        let bytes = r
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_vec()
            .ok()?;
        let mut v: Value = serde_json::from_slice(&bytes).ok()?;
        (v["success"] == true).then(|| v["result"].take())
    };
    let get = |url: &str| decode(http.get(url).header("Authorization", &auth).call().ok()?);
    let id = |v: &Value| {
        v["id"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
    };
    let mut name = c.domain.as_str();
    let zone = loop {
        let zones = get(&format!("{base}/zones?name={name}"))?;
        match zones.as_array()?.as_slice() {
            [z] if z["name"] == name => break id(z)?,
            [] => {
                name = name.split_once('.')?.1;
                if !name.contains('.') {
                    return None;
                }
            }
            _ => return None,
        }
    };
    let url = format!("{base}/zones/{zone}/dns_records");
    let records = get(&format!("{url}?type=A&name={}", c.domain))?;
    let body = json!({"name":c.domain,"type":"A","content":ip}).to_string();
    let req = match records.as_array()?.as_slice() {
        [] => http.post(&url),
        [r] if r["type"] == "A" && r["name"] == c.domain => {
            if r["content"] == ip.to_string() {
                return Some(());
            }
            http.patch(format!("{url}/{}", id(r)?))
        }
        _ => return None,
    };
    let saved = decode(
        req.header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .send(body.as_bytes())
            .ok()?,
    )?;
    (saved["name"] == c.domain && saved["content"] == ip.to_string()).then_some(())
}

async fn signed(c: &Config, ip: Ipv4Addr) -> Option<()> {
    let (host, port) = c.nameserver.rsplit_once(':')?;
    let input = format!(
        "server {} {}\nkey hmac-sha256:{} {}\nupdate delete {}. A\nupdate add {}. 300 A {}\nsend\n",
        host.trim_matches(['[', ']']),
        port,
        c.key_name,
        c.secret,
        c.domain,
        c.domain,
        ip
    );
    let mut child = Command::new("/usr/bin/nsupdate")
        .args(["-v", "-t", "10"])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(input.as_bytes()).await.ok()?;
    tokio::time::timeout(Duration::from_secs(15), child.wait())
        .await
        .ok()?
        .ok()?
        .success()
        .then_some(())
}

async fn publish(c: &Config, previous: Option<Ipv4Addr>, ip: Ipv4Addr) -> Option<Ipv4Addr> {
    if previous == Some(ip) {
        return Some(ip);
    }
    match c.method.as_str() {
        "rfc2136" => signed(c, ip).await?,
        "cloudflare" => {
            let config = c.clone();
            tokio::task::spawn_blocking(move || {
                cloudflare(&config, ip, "https://api.cloudflare.com/client/v4", agent())
            })
            .await
            .ok()??;
        }
        _ => return None,
    }
    Some(ip)
}
impl Service {
    pub(super) async fn update_dns(&self, state: &AppState, r: &mut Record, at: i64) -> Result<()> {
        let Some(c) = r.config.as_ref().filter(|c| c.ddns && c.valid(self.http)) else {
            return Ok(());
        };
        if at - r.dns.checked < 300 {
            return Ok(());
        }
        let current = tokio::task::spawn_blocking(external).await.ok().flatten();
        let result = match current {
            Some(ip) => publish(c, r.dns.address.filter(|_| !r.dns.failed), ip).await,
            None => None,
        };
        self.record_dns(state, r, at, result).await
    }
    async fn record_dns(
        &self,
        state: &AppState,
        r: &mut Record,
        at: i64,
        result: Option<Ipv4Addr>,
    ) -> Result<()> {
        if result.is_none() && !r.dns.failed {
            crate::dashboard::condition(state,"system","ddns",NotificationLevel::Warning,"Dynamic DNS".into(),
            "Could not check or update the public IPv4 address. Check connectivity and A record permissions. Retrying automatically.".into()).await?;
        }
        if r.dns.failed && result.is_some() {
            crate::inbox::clear(state, "ddns".into()).await?;
        }
        r.dns.failed = result.is_none();
        r.dns.address = result.or(r.dns.address);
        r.dns.checked = at;
        self.save(&state.sealer, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn failure_alerts_reset_on_success() {
        let d = tempfile::tempdir().unwrap();
        let svc = Service::new(d.path().join("dns"), false);
        let state = AppState::for_tests(None).0;
        let mut r = Record::default();
        for address in [None, None, Some(Ipv4Addr::LOCALHOST), None] {
            svc.record_dns(&state, &mut r, now(), address)
                .await
                .unwrap();
        }
        assert_eq!(
            state
                .store
                .run(|db| crate::store::notifications(db, 100))
                .await
                .unwrap()
                .iter()
                .filter(|v| v.title == "Dynamic DNS")
                .count(),
            2
        );
    }
    #[tokio::test]
    #[ignore = "requires isolated signed DNS and provider fixtures"]
    async fn update_records() {
        let mut c = super::super::tests::config();
        c.method = "rfc2136".into();
        c.nameserver = "127.0.0.1:53".into();
        c.key_name = "acme.".into();
        c.secret = std::env::var("TEST_KEY").unwrap();
        let ip = Ipv4Addr::new(192, 0, 2, 7);
        let first = publish(&c, None, ip).await.unwrap();
        assert_eq!(publish(&c, Some(first), ip).await, Some(ip));
        let next = Ipv4Addr::new(192, 0, 2, 8);
        assert_eq!(publish(&c, Some(first), next).await, Some(next));
        c.secret = std::env::var("TEST_TOKEN").unwrap();
        let http: ureq::Agent = ureq::Agent::config_builder()
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build()
            .into();
        for addr in [ip, next, next] {
            cloudflare(&c, addr, "https://127.0.0.1:9443/client/v4", http.clone()).unwrap();
        }
        println!("DDNS_OK");
    }
}
