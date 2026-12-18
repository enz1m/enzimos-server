//! Anonymous distribution API. We download exact blobs ourselves so the
//! engine never resolves a mutable tag or forwards credentials on a redirect.
use enzimos_server_apps::custom::{Image, reference, sha};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::Path;
use std::process::{Command, Stdio};
use url::Url;

type Result<T> = std::result::Result<T, String>;
const ACCEPT: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json";
fn public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_documentation()
        || a == 0
        || a >= 224
        || matches!(
            (a, b, c),
            (100, 64..=127, _) | (192, 0, 0) | (192, 88, 99) | (198, 18..=19, _)
        ))
}
fn hash(data: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(data))
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Request {
    Manifest,
    Token,
    Blob,
}

fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => public(v),
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            // Global unicast only. Exclude protocol assignments, documentation
            // and transition prefixes that can encode a non-public IPv4 host.
            (0x2000..0x4000).contains(&a)
                && !(a == 0x2001 && (b <= 0x01ff || b == 0x0db8))
                && a != 0x2002
                && !(a == 0x3fff && b < 0x1000)
        }
    }
}

fn choose_address(mut addresses: impl Iterator<Item = IpAddr>) -> Result<IpAddr> {
    let mut selected = addresses.next().ok_or("Registry unavailable")?;
    if !public_address(selected) {
        return Err("Non-public registry address".into());
    }
    for ip in addresses {
        if !public_address(ip) {
            return Err("Non-public registry address".into());
        }
        if ip.is_ipv4() && selected.is_ipv6() {
            selected = ip;
        }
    }
    Ok(selected)
}

fn pinned(reg: &str, host: &str, kind: Request) -> bool {
    reg == host
        || match reg {
            "registry-1.docker.io" => kind == Request::Token && host == "auth.docker.io",
            "lscr.io" => matches!(host, "ghcr.io" | "cr.linuxserver.io"),
            _ => false,
        }
}
fn destination(reg: &str, url: &Url, kind: Request, redirect: bool) -> Result<String> {
    let host = url.host_str().ok_or("Missing registry host")?;
    let blob_redirect = redirect
        && kind == Request::Blob
        && matches!(reg, "registry-1.docker.io" | "ghcr.io" | "lscr.io");
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().contains(['"', '\\', '\r', '\n'])
        || !(blob_redirect || pinned(reg, host, kind))
    {
        return Err("Registry destination not permitted".into());
    }
    Ok(host.into())
}
fn header<'a>(headers: &'a str, key: &str) -> Option<&'a str> {
    headers
        .lines()
        .filter_map(|s| s.split_once(':'))
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.trim())
}
struct Client {
    host: String,
    repo: String,
    token: Option<(String, String)>,
}
impl Client {
    fn transfer(&mut self, mut url: Url, path: &Path, limit: u64, kind: Request) -> Result<()> {
        for hop in 0..6 {
            let host = destination(&self.host, &url, kind, hop != 0)?;
            // Each request uses a fresh curl process without automatic redirects.
            // Bind curl to this exact verified answer so it cannot resolve again.
            let ip = match url.host().ok_or("Missing host")? {
                url::Host::Ipv4(v) => choose_address(std::iter::once(IpAddr::V4(v)))?,
                url::Host::Ipv6(v) => choose_address(std::iter::once(IpAddr::V6(v)))?,
                url::Host::Domain(domain) => choose_address(
                    (domain, 443)
                        .to_socket_addrs()
                        .map_err(|_| "Registry unavailable")?
                        .map(|s| s.ip()),
                )?,
            };
            let address = match ip {
                IpAddr::V4(v) => v.to_string(),
                IpAddr::V6(v) => format!("[{v}]"),
            };
            let authenticate = kind != Request::Token && pinned(&self.host, &host, kind);
            let mut cfg = format!("url = \"{}\"\n", url.as_str());
            if let Some((origin, bearer)) = &self.token
                && origin == &host
                && authenticate
            {
                cfg.push_str(&format!("header = \"Authorization: Bearer {bearer}\"\n"));
            }
            let mut child = Command::new("/usr/bin/curl")
                .env_clear()
                .args([
                    "-q",
                    "--silent",
                    "--globoff",
                    "--proto",
                    "=https",
                    "--connect-timeout",
                    "10",
                    "--max-time",
                    "240",
                    "--max-filesize",
                    &limit.to_string(),
                    "--header",
                    &format!("Accept: {ACCEPT}"),
                    "--dump-header",
                    "-",
                    "--output",
                ])
                .arg(path)
                .args(
                    url.domain()
                        .into_iter()
                        .flat_map(|_| ["--resolve".to_owned(), format!("{host}:443:{address}")]),
                )
                .args(["--config", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| "Registry client unavailable")?;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(cfg.as_bytes())
                .map_err(|_| "Request failed")?;
            let out = child
                .wait_with_output()
                .map_err(|_| "Registry read failed")?;
            if !out.status.success() {
                return Err("Registry download failed or exceeded its limit".into());
            }
            let headers =
                std::str::from_utf8(&out.stdout).map_err(|_| "Invalid registry response")?;
            match headers.split_whitespace().nth(1) {
                Some("200") => return Ok(()),
                Some("301" | "302" | "303" | "307" | "308") => {
                    url = url
                        .join(header(headers, "location").ok_or("Missing registry location")?)
                        .map_err(|_| "Invalid redirect")?
                }
                Some("401")
                    if authenticate && self.token.as_ref().is_none_or(|(h, _)| h != &host) =>
                {
                    let challenge = header(headers, "www-authenticate")
                        .and_then(|h| h.strip_prefix("Bearer "))
                        .ok_or("Only public images are supported")?;
                    let field = |key: &str| {
                        challenge
                            .split(',')
                            .filter_map(|part| part.trim().split_once('='))
                            .find(|(k, _)| *k == key)
                            .map(|(_, v)| v.trim_matches('"'))
                    };
                    let mut auth = Url::parse(field("realm").ok_or("No token endpoint")?)
                        .map_err(|_| "Invalid token endpoint")?;
                    auth.query_pairs_mut()
                        .append_pair("service", field("service").unwrap_or(&host))
                        .append_pair("scope", &format!("repository:{}:pull", self.repo));
                    self.transfer(auth, path, 65536, Request::Token)?;
                    let token = json_file(path)?;
                    let bearer = token["token"]
                        .as_str()
                        .or_else(|| token["access_token"].as_str())
                        .filter(|v| {
                            !v.is_empty()
                                && v.bytes()
                                    .all(|b| b.is_ascii_alphanumeric() || b"_-+./=".contains(&b))
                        })
                        .ok_or("Registry token unavailable")?;
                    self.token = Some((host, bearer.into()));
                }
                _ => return Err("Public image or requested platform unavailable".into()),
            }
        }
        Err("Too many registry redirects".into())
    }
    fn fetch(&mut self, kind: &str, id: &str, path: &Path, max: u64) -> Result<()> {
        let url = Url::parse(&format!(
            "https://{}/v2/{}/{kind}/{id}",
            self.host, self.repo
        ))
        .map_err(|_| "Invalid image reference")?;
        let scope = match kind {
            "blobs" if sha(id) => Request::Blob,
            "manifests" => Request::Manifest,
            _ => return Err("Expected a content-addressed blob".into()),
        };
        self.transfer(url, path, max, scope)?;
        if sha(id) {
            let mut f = std::fs::File::open(path).map_err(|_| "Image unavailable")?;
            let mut digest = Sha256::new();
            io::copy(&mut f, &mut digest).map_err(|_| "Cannot read image")?;
            if format!("sha256:{:x}", digest.finalize()) != id {
                return Err("Image digest mismatch".into());
            }
        }
        Ok(())
    }
}
fn json_file(path: &Path) -> Result<Value> {
    serde_json::from_slice(&std::fs::read(path).map_err(|_| "Download unavailable")?)
        .map_err(|_| "Invalid registry JSON".into())
}
fn digest(v: &Value) -> Result<String> {
    v["digest"]
        .as_str()
        .filter(|s| sha(s))
        .map(str::to_owned)
        .ok_or("Missing image digest".into())
}
fn strings(value: &Value) -> Result<Vec<String>> {
    if value.is_null() {
        return Ok(vec![]);
    }
    serde_json::from_value(value.clone()).map_err(|_| "Invalid image defaults".into())
}
fn client(registry: &str, repository: &str) -> Client {
    Client {
        host: if registry == "docker.io" {
            "registry-1.docker.io".into()
        } else {
            registry.into()
        },
        repo: repository.into(),
        token: None,
    }
}
pub(super) fn resolve(raw: &str) -> Result<Image> {
    let (registry, repository, reference) = reference(raw)?;
    let mut c = client(&registry, &repository);
    let temp = tempfile::tempdir_in(if cfg!(test) {
        std::env::temp_dir()
    } else {
        "/run".into()
    })
    .map_err(|_| "No private workspace")?;
    let p = temp.path().join("manifest");
    c.fetch("manifests", &reference, &p, 4194304)?;
    let index = hash(&std::fs::read(&p).map_err(|_| "Manifest unavailable")?);
    let top = json_file(&p)?;
    let manifest = if let Some(list) = top["manifests"].as_array() {
        let selected = list
            .iter()
            .find(|m| m["platform"]["os"] == "linux" && m["platform"]["architecture"] == "amd64")
            .ok_or("No linux/amd64 image")?;
        let id = digest(selected)?;
        c.fetch("manifests", &id, &p, 4194304)?;
        id
    } else {
        index.clone()
    };
    let spec = json_file(&p)?;
    let config = digest(&spec["config"])?;
    c.fetch("blobs", &config, &p, 4194304)?;
    let data = json_file(&p)?;
    if data["os"] != "linux" || data["architecture"] != "amd64" {
        return Err("Only linux/amd64 images are supported".into());
    }
    let defaults = &data["config"];
    let env = strings(&defaults["Env"])?
        .iter()
        .map(|s| s.split('=').next().unwrap_or("").to_string())
        .collect();
    let volumes = defaults["Volumes"]
        .as_object()
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    Ok(Image {
        registry,
        repository,
        reference,
        index,
        manifest,
        config,
        entrypoint: strings(&defaults["Entrypoint"])?,
        command: strings(&defaults["Cmd"])?,
        volumes,
        health: defaults["Healthcheck"]["Test"].is_array(),
        env,
    })
}

pub(super) fn load(image: &Image, workspace: &Path) -> Result<()> {
    let tmp = tempfile::tempdir_in(workspace).map_err(|_| "No space for verified layers")?;
    let dir = tmp.path();
    let mut c = client(&image.registry, &image.repository);
    let manifest = dir.join("manifest.json");
    c.fetch("manifests", &image.manifest, &manifest, 4194304)?;
    let spec = json_file(&manifest)?;
    if digest(&spec["config"])? != image.config {
        return Err("Configuration changed".into());
    }
    let config = format!("{}.json", &image.config[7..]);
    c.fetch("blobs", &image.config, &dir.join(&config), 4194304)?;
    let mut layers = Vec::new();
    let mut remaining = 8u64 << 30;
    for layer in spec["layers"]
        .as_array()
        .filter(|l| l.len() <= 128)
        .ok_or("Invalid layer list")?
    {
        let id = digest(layer)?;
        let size = layer["size"]
            .as_u64()
            .filter(|n| *n > 0 && *n <= remaining)
            .ok_or("Image exceeds 8 GiB")?;
        remaining -= size;
        let name = format!("{}.tar", &id[7..]);
        c.fetch("blobs", &id, &dir.join(&name), size)?;
        layers.push(name);
    }
    let body = json!([{"Config":config,"RepoTags":[],"Layers":layers}]);
    std::fs::write(manifest, body.to_string()).map_err(|_| "Cannot prepare image")?;
    let mut archive = Command::new("/usr/bin/tar")
        .current_dir(dir)
        .args(["-cf", "-", "."])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Archive unavailable")?;
    let loaded = Command::new("/usr/bin/docker")
        .env_clear()
        .args(["--host=unix:///run/docker.sock", "image", "load", "--quiet"])
        .stdin(archive.stdout.take().unwrap())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let packed = archive.wait();
    if !loaded.is_ok_and(|s| s.success()) || !packed.is_ok_and(|s| s.success()) {
        return Err("Verified image import failed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires public registry access"]
    fn public_manifest() {
        let image = super::resolve("busybox:1.37").unwrap();
        assert_eq!(image.config.len(), 71);
        assert!(image.manifest.starts_with("sha256:"));
    }
    #[test]
    fn restrict_destinations() {
        for ip in [
            "127.0.0.1",
            "169.254.169.254",
            "10.0.2.2",
            "100.65.1.1",
            "192.168.11.20",
            "0.0.0.0",
            "224.0.0.1",
        ] {
            assert!(!super::public(ip.parse().unwrap()));
        }
    }
    #[test]
    fn only_a_verified_blob_request_can_follow_public_cdn_redirects() {
        use super::*;
        let reg = "registry-1.docker.io";
        let permitted = |s: &str, kind, redirect| {
            destination(reg, &Url::parse(s).unwrap(), kind, redirect).is_ok()
        };
        assert!(permitted(
            "https://registry-1.docker.io/v2/library/busybox/blobs/sha256:abc",
            Request::Blob,
            false
        ));
        assert!(permitted(
            "https://auth.docker.io/token",
            Request::Token,
            false
        ));
        for url in [
            "https://production.cloudfront.docker.com/b",
            "https://docker-images-prod.s3.dualstack.us-east-1.amazonaws.com/b",
            "https://production.cloudflare.docker.com/b",
        ] {
            assert!(permitted(url, Request::Blob, true));
            assert!(!permitted(url, Request::Blob, false));
            assert!(!permitted(url, Request::Token, true));
            assert!(!permitted(url, Request::Manifest, true));
        }
        assert!(!permitted(
            "http://production.cloudflare.docker.com/b",
            Request::Blob,
            true
        ));
        assert!(!permitted(
            "https://user@cdn.example/b",
            Request::Blob,
            true
        ));
        assert!(!permitted(
            "https://other.invalid/token",
            Request::Token,
            true
        ));
        assert!(
            destination(
                "lscr.io",
                &Url::parse("https://ghcr.io/token").unwrap(),
                Request::Token,
                true
            )
            .is_ok()
        );
        assert!(
            destination(
                "mirror.example",
                &Url::parse("https://other.invalid/b").unwrap(),
                Request::Blob,
                true
            )
            .is_err()
        );
    }
    #[test]
    fn reject_private_literals_and_mixed_dns_answers() {
        use super::*;
        let public = "1.1.1.1".parse().unwrap();
        assert_eq!(choose_address([public].into_iter()).unwrap(), public);
        for bad in [
            "127.0.0.1",
            "169.254.169.254",
            "10.0.2.2",
            "::1",
            "fc00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
            "2002:7f00:1::",
            "2001:db8::1",
        ] {
            let ip = bad.parse().unwrap();
            assert!(choose_address([ip].into_iter()).is_err());
            assert!(choose_address([public, ip].into_iter()).is_err());
            assert!(choose_address([ip, public].into_iter()).is_err());
        }
    }
}
