use mdns_sd::{HostnameResolutionEvent, ServiceDaemon};
use std::time::{Duration, Instant};

fn first_free(mut name: String, suggest: bool) -> String {
    let deadline = Instant::now() + Duration::from_millis(1700);
    let local = if_addrs::get_if_addrs().unwrap_or_default();
    if !local.iter().any(|i| !i.is_loopback()) {
        return name;
    }
    let Ok(daemon) = ServiceDaemon::new() else {
        return name;
    };
    let mut suffix = 2;
    'names: while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(events) =
            daemon.resolve_hostname(&format!("{name}.local."), Some(left.as_millis() as u64))
        else {
            break;
        };
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match events.recv_timeout(left) {
                Ok(HostnameResolutionEvent::AddressesFound(_, ips)) => {
                    if ips
                        .iter()
                        .any(|a| !local.iter().any(|i| i.ip() == a.to_ip_addr()))
                    {
                        if !suggest {
                            name.clear();
                            break 'names;
                        }
                        name = format!("tower-{suffix}");
                        suffix += 1;
                        continue 'names;
                    }
                }
                Ok(
                    HostnameResolutionEvent::SearchTimeout(_)
                    | HostnameResolutionEvent::SearchStopped(_),
                )
                | Err(_) => break 'names,
                _ => {}
            }
        }
    }
    let _ = daemon.shutdown();
    name
}

pub fn suggested() -> String {
    first_free("tower".into(), true)
}

pub fn taken(name: &str) -> bool {
    first_free(name.to_owned(), false).is_empty()
}
