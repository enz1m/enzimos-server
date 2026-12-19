//! One transient job per native stream. The watchdog never waits on the
//! data pipe mutex, so a stopped reader cannot suppress cancellation.
use super::{
    control::deny,
    native::opaque,
    stream::{Expected, Filter},
};
use data_encoding::BASE64;
use std::{
    collections::BTreeMap,
    io::{Read, Result},
    process::{Child, Command, Stdio},
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
const FRAME: usize = 256 * 1024;
static LIVE: LazyLock<Mutex<BTreeMap<String, Lease>>> = LazyLock::new(Default::default);
struct Lease {
    pool: String,
    device: String,
    grant: String,
    touched: Instant,
    io: Arc<Mutex<Pipe>>,
}
struct Pipe {
    child: Child,
    filter: Option<Filter>,
    seq: u64,
}
fn stop(key: &str, mut lease: Lease) {
    let _ = Command::new("/usr/bin/timeout")
        .args([
            "--foreground",
            "10",
            "/usr/bin/systemctl",
            "stop",
            &format!("enzimos-replica-{key}.service"),
        ])
        .status();
    if let Some(lock) = Arc::get_mut(&mut lease.io)
        && let Ok(p) = lock.get_mut()
    {
        let _ = p.child.kill();
        let _ = p.child.wait();
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
pub fn cancel(device: Option<&str>, grant: Option<&str>) {
    let mut pending = vec![];
    if let Ok(mut map) = LIVE.lock() {
        let ids = map
            .iter()
            .filter(|(_, l)| {
                l.touched.elapsed() >= Duration::from_secs(15)
                    || device == Some(l.device.as_str())
                    || grant == Some(l.grant.as_str())
            })
            .map(|(key, _)| key.clone())
            .collect::<Vec<_>>();
        for key in ids {
            if let Some(l) = map.remove(&key) {
                pending.push((key, l));
            }
        }
    }
    for (key, l) in pending {
        stop(&key, l);
    }
}
pub fn open(
    key: &str,
    pool: &str,
    device: &str,
    grant: &str,
    args: &[String],
    expected: Option<Expected>,
) -> Result<()> {
    if !opaque(key) {
        return Err(deny());
    }
    let mut live = LIVE.lock().map_err(|_| deny())?;
    if live.len() >= 4 || live.contains_key(key) || live.values().any(|l| l.pool == pool) {
        return Err(deny());
    }
    let receive = expected.is_some();
    let mut command = Command::new("/usr/bin/systemd-run");
    let child = command
        .env_clear()
        .env("PATH", "/usr/bin")
        .args([
            "--quiet",
            "--pipe",
            "--wait",
            "--collect",
            &format!("--unit=enzimos-replica-{key}"),
            "--property=RuntimeMaxSec=6h",
            "--property=MemoryMax=512M",
            "--property=TasksMax=32",
            "--property=CPUQuota=100%",
            "--property=LimitCORE=0",
            "--property=TimeoutStopSec=5s",
            "--property=KillMode=control-group",
            "--property=BindsTo=enzimos-server-system.service",
            "/usr/bin/zfs",
        ])
        .args(args)
        .stdin(if receive {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if receive {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(Stdio::null())
        .spawn()?;
    let pipe = Pipe {
        child,
        filter: expected.map(Filter::new),
        seq: 0,
    };
    live.insert(
        key.into(),
        Lease {
            pool: pool.into(),
            device: device.into(),
            grant: grant.into(),
            touched: Instant::now(),
            io: Arc::new(Mutex::new(pipe)),
        },
    );
    Ok(())
}
pub fn is_live(key: &str) -> bool {
    LIVE.lock().is_ok_and(|live| live.contains_key(key))
}
pub fn touch(key: &str, grant: &str) -> Result<()> {
    let mut live = LIVE.lock().map_err(|_| deny())?;
    let lease = live
        .get_mut(key)
        .filter(|l| l.grant == grant && l.touched.elapsed() < Duration::from_secs(15))
        .ok_or_else(deny)?;
    lease.touched = Instant::now();
    Ok(())
}
fn release(key: &str, io: Arc<Mutex<Pipe>>) {
    let removed = LIVE.lock().ok().and_then(|mut live| {
        if live.get(key).is_some_and(|l| Arc::ptr_eq(&l.io, &io)) {
            live.remove(key)
        } else {
            None
        }
    });
    drop(io);
    if let Some(lease) = removed {
        stop(key, lease);
    }
}
pub fn frame(key: &str, grant: &str, seq: u64, data: Option<&str>) -> Result<String> {
    let io = {
        let live = LIVE.lock().map_err(|_| deny())?;
        live.get(key)
            .filter(|l| l.grant == grant && l.touched.elapsed() < Duration::from_secs(15))
            .ok_or_else(deny)?
            .io
            .clone()
    };
    let mut p = io.try_lock().map_err(|_| deny())?;
    let outcome = (|| -> Result<(String, bool)> {
        if p.seq != seq {
            return Err(deny());
        }
        let Pipe { child, filter, .. } = &mut *p;
        let (result, end) = if let Some(frame) = data {
            let bytes = BASE64.decode(frame.as_bytes()).map_err(|_| deny())?;
            if bytes.len() > FRAME {
                return Err(deny());
            }
            let input = child.stdin.as_mut().ok_or_else(deny)?;
            if bytes.is_empty() {
                filter.take().ok_or_else(deny)?.finish(input)?;
                drop(child.stdin.take());
            } else {
                // A rejected frame may have emitted a prefix. Never let a
                // retry continue this partially mutated filter.
                let mut active = filter.take().ok_or_else(deny)?;
                active.push(&bytes, input)?;
                *filter = Some(active);
            }
            (String::new(), bytes.is_empty())
        } else {
            let mut bytes = vec![0; FRAME];
            let mut n = 0;
            let output = child.stdout.as_mut().ok_or_else(deny)?;
            while n < FRAME {
                let count = output.read(&mut bytes[n..])?;
                if count == 0 {
                    break;
                }
                n += count;
            }
            (BASE64.encode(&bytes[..n]), n == 0)
        };
        if end && !child.wait()?.success() {
            return Err(deny());
        }
        p.seq += 1;
        Ok((result, end))
    })();
    drop(p);
    let (result, end) = match outcome {
        Ok(ok) => ok,
        Err(e) => {
            release(key, io);
            return Err(e);
        }
    };
    let mut live = LIVE.lock().map_err(|_| deny())?;
    if !live.get(key).is_some_and(|l| Arc::ptr_eq(&l.io, &io)) {
        return Err(deny());
    }
    if end {
        live.remove(key);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_error_releases_lease_immediately() {
        let key = "0123456789abcdef0123456789abcdef";
        let grant = "fedcba9876543210fedcba9876543210";
        let child = Command::new("/usr/bin/cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let expected = Expected {
            name: "tank/data@replica-1".into(),
            raw: false,
            resume: false,
            base: None,
            end: 42,
            max_bytes: 1024 * 1024,
        };
        LIVE.lock().unwrap().insert(
            key.into(),
            Lease {
                pool: "pool-frame-err-test".into(),
                device: "dev".into(),
                grant: grant.into(),
                touched: Instant::now(),
                io: Arc::new(Mutex::new(Pipe {
                    child,
                    filter: Some(Filter::new(expected)),
                    seq: 0,
                })),
            },
        );
        // Malformed ZFS stream header (312 zero bytes has invalid magic/version).
        let bad = BASE64.encode(&[0u8; 312]);
        assert!(frame(key, grant, 0, Some(&bad)).is_err());
        assert!(!LIVE.lock().unwrap().contains_key(key));
        assert!(touch(key, grant).is_err());
    }
}
