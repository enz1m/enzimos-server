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

fn duckdns(c: &Config, ip: Ipv4Addr, base: &str, http: ureq::Agent) -> Option<()> {
    let sub = c.domain.strip_suffix(".duckdns.org")?;
    if sub.is_empty() || sub.contains('.') {
        return None;
    }
    let mut url = url::Url::parse(base).ok()?;
    url.query_pairs_mut()
        .append_pair("domains", sub)
        .append_pair("token", &c.secret)
        .append_pair("ip", &ip.to_string());
    let mut r = http.get(url.as_str()).call().ok()?;
    if !r.status().is_success() {
        return None;
    }
    let body = r.body_mut().with_config().limit(64).read_to_string().ok()?;
    (body.trim() == "OK").then_some(())
}

fn porkbun(c: &Config, ip: Ipv4Addr, base: &str, http: ureq::Agent) -> Option<()> {
    let post = |path: &str, body: Value| -> Option<Value> {
        let mut r = http
            .post(format!("{base}/{path}"))
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .ok()?;
        if !r.status().is_success() {
            return None;
        }
        let bytes = r
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_vec()
            .ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        (v["status"] == "SUCCESS").then_some(v)
    };
    let auth = json!({ "apikey": c.key_name, "secretapikey": c.secret });
    let mut zone = c.domain.as_str();
    let (apex, sub) = loop {
        let sub = c
            .domain
            .strip_suffix(zone)
            .and_then(|p| p.strip_suffix('.'))
            .unwrap_or("");
        let lookup = if sub.is_empty() {
            format!("dns/retrieveByNameType/{zone}/A")
        } else {
            format!("dns/retrieveByNameType/{zone}/A/{sub}")
        };
        if let Some(res) = post(&lookup, auth.clone()) {
            if let Some(records) = res["records"].as_array()
                && records
                    .iter()
                    .any(|r| r["content"].as_str() == Some(&ip.to_string()))
            {
                return Some(());
            }
            break (zone, sub);
        }
        zone = zone.split_once('.')?.1;
        if !zone.contains('.') {
            return None;
        }
    };
    let edit_path = if sub.is_empty() {
        format!("dns/editByNameType/{apex}/A")
    } else {
        format!("dns/editByNameType/{apex}/A/{sub}")
    };
    let edit_body = json!({
        "apikey": c.key_name,
        "secretapikey": c.secret,
        "content": ip.to_string(),
        "ttl": "300"
    });
    if post(&edit_path, edit_body).is_some() {
        return Some(());
    }
    let create_body = json!({
        "apikey": c.key_name,
        "secretapikey": c.secret,
        "name": sub,
        "type": "A",
        "content": ip.to_string(),
        "ttl": "300"
    });
    post(&format!("dns/create/{apex}"), create_body).map(|_| ())
}

fn namecheap_split(domain: &str) -> Option<(&str, &str)> {
    let mut parts = domain.rsplit('.');
    let tld = parts.next()?;
    let sld = parts.next()?;
    let root_len = sld.len() + 1 + tld.len();
    if domain.len() == root_len {
        Some(("@", domain))
    } else {
        let host = domain.get(..domain.len() - root_len - 1)?;
        Some((host, &domain[domain.len() - root_len..]))
    }
}

fn namecheap(c: &Config, ip: Ipv4Addr, base: &str, http: ureq::Agent) -> Option<()> {
    let (host, root) = namecheap_split(&c.domain)?;
    if c.ddns_secret.is_empty() {
        return None;
    }
    let mut url = url::Url::parse(base).ok()?;
    url.query_pairs_mut()
        .append_pair("host", host)
        .append_pair("domain", root)
        .append_pair("password", &c.ddns_secret)
        .append_pair("ip", &ip.to_string());
    let mut r = http.get(url.as_str()).call().ok()?;
    if !r.status().is_success() {
        return None;
    }
    let body = r
        .body_mut()
        .with_config()
        .limit(16 * 1024)
        .read_to_string()
        .ok()?;
    body.contains("<ErrCount>0</ErrCount>").then_some(())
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
        "duckdns" => {
            let config = c.clone();
            tokio::task::spawn_blocking(move || {
                duckdns(&config, ip, "https://www.duckdns.org/update", agent())
            })
            .await
            .ok()??;
        }
        "porkbun" => {
            let config = c.clone();
            tokio::task::spawn_blocking(move || {
                porkbun(&config, ip, "https://api.porkbun.com/api/json/v3", agent())
            })
            .await
            .ok()??;
        }
        "namecheap" => {
            let config = c.clone();
            tokio::task::spawn_blocking(move || {
                namecheap(
                    &config,
                    ip,
                    "https://dynamicdns.park-your-domain.com/update",
                    agent(),
                )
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

    #[test]
    fn duckdns_porkbun_and_namecheap_ddns_updates() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        assert_eq!(
            namecheap_split("home.example.com"),
            Some(("home", "example.com"))
        );
        assert_eq!(namecheap_split("example.com"), Some(("@", "example.com")));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let (status, body) = if first.starts_with("GET /duck?")
                    && first.contains("domains=mybox")
                {
                    ("200 OK", "OK")
                } else if first.starts_with("POST /pb/dns/retrieveByNameType/example.com/A/box") {
                    ("200 OK", r#"{"status":"SUCCESS","records":[]}"#)
                } else if first.starts_with("POST /pb/dns/editByNameType/example.com/A/box") {
                    ("200 OK", r#"{"status":"SUCCESS"}"#)
                } else if first.starts_with("GET /nc?")
                    && first.contains("host=box")
                    && first.contains("domain=example.com")
                {
                    ("200 OK", "<ErrCount>0</ErrCount>")
                } else {
                    ("400 Bad Request", "KO")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let ip = Ipv4Addr::new(198, 51, 100, 42);
        let mut c = super::super::tests::config();
        c.domain = "mybox.duckdns.org".into();
        c.method = "duckdns".into();
        c.secret = "tok".into();
        duckdns(&c, ip, &format!("http://{addr}/duck"), agent()).unwrap();

        c.domain = "box.example.com".into();
        c.method = "porkbun".into();
        c.key_name = "pk".into();
        c.secret = "sk".into();
        porkbun(&c, ip, &format!("http://{addr}/pb"), agent()).unwrap();

        c.method = "namecheap".into();
        c.ddns_secret = "ddnspass".into();
        namecheap(&c, ip, &format!("http://{addr}/nc"), agent()).unwrap();

        server.join().unwrap();
    }
}
