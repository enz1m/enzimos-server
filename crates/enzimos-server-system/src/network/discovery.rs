//! wsdd binds only to the same wired LAN the server advertises to peers.
//! Its metadata and multicast ports also have an independent ingress check.
use super::{Refusal, bad, pending, run, try_run};
use crate::vpn::{lan_links, nft};
use std::sync::Mutex;
static ACTIVE: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);
const ENV: &str = "/run/enzimos-server-system/wsdd.env";

fn rules(links: &[(String, String)]) -> String {
    let mut rules = String::from("table inet enzimos_wsdd\ndelete table inet enzimos_wsdd\n");
    if !links.is_empty() {
        rules.push_str("table inet enzimos_wsdd {\nchain input { type filter hook input priority -5; policy accept;\n");
        for (dev, net) in links {
            for port in ["tcp dport 5357", "udp dport 3702"] {
                rules.push_str(&format!("iifname \"{dev}\" ip saddr {net} {port} accept\n"));
            }
        }
        rules.push_str("tcp dport 5357 drop\nudp dport 3702 drop\n}\n}\n");
    }
    rules
}

pub fn refresh(sharing: bool) -> Result<(), Refusal> {
    let mut current = ACTIVE.lock().map_err(|_| bad("Discovery unavailable"))?;
    let links = if sharing && pending()?.is_none() {
        lan_links()
    } else {
        Vec::new()
    };
    if current.as_ref() == Some(&links)
        && (links.is_empty()
            || try_run("systemctl", &["is-active", "--quiet", "wsdd.service"]).is_some())
    {
        return Ok(());
    }
    *current = None;
    if std::path::Path::new(ENV).exists() {
        std::fs::remove_file(ENV).map_err(|e| bad(e.to_string()))?;
    }
    nft(&rules(&links))?;
    if let Some((dev, _)) = links.first() {
        std::fs::create_dir_all("/run/enzimos-server-system").map_err(|e| bad(e.to_string()))?;
        std::fs::write(ENV, format!("WSDD_PARAMS=-4 -i {dev}\n"))
            .map_err(|e| bad(e.to_string()))?;
    }
    // It starts after Samba, which may be waiting for this service to stop.
    let verb = if links.is_empty() { "stop" } else { "restart" };
    run(
        "network-failed",
        "systemctl",
        &[verb, "--no-block", "wsdd.service"],
    )?;
    *current = Some(links);
    Ok(())
}
#[cfg(test)]
mod tests {
    #[test]
    fn both_ports_require_valid_ingress_and_source() {
        let rules = super::rules(&[("enp1s0".into(), "10.0.2.0/24".into())]);
        for port in ["tcp dport 5357", "udp dport 3702"] {
            assert!(rules.contains(&format!(
                "iifname \"enp1s0\" ip saddr 10.0.2.0/24 {port} accept"
            )));
            assert!(rules.contains(&format!("{port} drop")));
        }
    }
}
