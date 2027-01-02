//! The API only receives a stream. A stalled client cannot keep a pool open.
use super::{Apps, app_pool_id};
use crate::{
    operation::Refusal,
    safe_fs,
    storage::{self, POOL_ROOT, state::StateFiles},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

#[cfg(not(test))]
const FENCE: &str = "/run/enzimos-server-ai-fence";
use crate::storage::state::ManagedPool;
use std::sync::{
    Arc, Condvar,
    atomic::{AtomicBool, Ordering},
};

pub(super) const PRIVATE: &str = ".enzimos-models";
static CLOSING: Mutex<BTreeMap<String, usize>> = Mutex::new(BTreeMap::new());
static ACTIVE: Mutex<BTreeMap<String, (String, Arc<AtomicBool>)>> = Mutex::new(BTreeMap::new());
static RELEASED: Condvar = Condvar::new();
fn busy() -> Refusal {
    Refusal(
        "pool-in-use",
        "Model storage is busy. Try again shortly.".into(),
    )
}
fn fence(key: &str) -> PathBuf {
    #[cfg(test)]
    let dir = std::env::temp_dir().join(format!("ai-fence-{}", std::process::id()));
    #[cfg(not(test))]
    let dir = Path::new(FENCE);
    dir.join(key)
}
fn marked(key: &str) -> bool {
    fence(key).exists()
}

struct Access(String, Arc<AtomicBool>);
impl Access {
    fn begin(name: &str, id: &str, model: &str) -> Result<Self, Refusal> {
        let mut active = ACTIVE.lock().unwrap();
        if marked(id) || marked(name) || active.contains_key(name) {
            return Err(busy());
        }
        let flag = Arc::new(AtomicBool::new(false));
        active.insert(name.into(), (model.into(), flag.clone()));
        Ok(Self(name.into(), flag))
    }
    fn cancelled(&self) -> bool {
        self.1.load(Ordering::Acquire)
    }
}
impl Drop for Access {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().remove(&self.0);
        RELEASED.notify_all();
    }
}

pub(crate) struct Closing(String);
impl Drop for Closing {
    fn drop(&mut self) {
        let mut map = CLOSING.lock().unwrap();
        if let Some(count) = map.get_mut(&self.0) {
            *count -= 1;
            if *count == 0 {
                map.remove(&self.0);
            }
        }
    }
}

// Markers outlive failed close attempts. Remove one only after storage
// confirms the mount is open for normal workloads again.
pub(crate) fn opened(key: &str) {
    let map = CLOSING.lock().unwrap();
    if !map.contains_key(key) && marked(key) {
        let _ = std::fs::remove_file(fence(key));
    }
}
/// The pool has left this server. Another one can take its name.
pub(crate) fn forget(pool: &ManagedPool) {
    for key in keys(pool) {
        opened(&key);
    }
}
fn keys(pool: &ManagedPool) -> impl Iterator<Item = String> {
    app_pool_id(pool).into_iter().chain([pool.name.clone()])
}
pub(crate) fn reconcile(state: &StateFiles) {
    if !std::fs::read_dir(fence("")).is_ok_and(|mut d| d.next().is_some()) {
        return;
    }
    for pool in state.durable().pools {
        if keys(&pool).any(|key| marked(&key)) && state.require_open(&pool.name).is_ok() {
            forget(&pool);
        }
    }
}
pub(crate) fn withdraw(pool: &ManagedPool) -> Closing {
    close(
        &pool.name,
        &app_pool_id(pool).unwrap_or_else(|| pool.name.clone()),
    )
}
fn stop_inference(mut run: impl FnMut(&[&str]) -> Result<String, Refusal>) -> Result<(), Refusal> {
    const SERVICE: &str = "enzimos-server-ai.service";
    const SOCKET: &str = "enzimos-server-ai-proxy.socket";
    if let Err(e) = run(&["-k1", "3", "systemctl", "stop", SERVICE]) {
        // A request on the proxy socket can replace the stop job with a start.
        if run(&["-k1", "1", "systemctl", "is-active", "--quiet", SOCKET]).is_err() {
            return Err(e);
        }
        let stopped = run(&["-k1", "3", "systemctl", "stop", SOCKET, SERVICE]);
        if let Err(e) = run(&["-k1", "3", "systemctl", "--job-mode=fail", "start", SOCKET]) {
            tracing::warn!(%e, "could not restore the Local AI socket");
        }
        stopped?;
    }
    Ok(())
}

// Never refuses: the unmount reports a pool that is still in use.
pub(crate) fn close(pool: &str, key: &str) -> Closing {
    let mut map = CLOSING.lock().unwrap();
    if let Err(e) = std::fs::write(fence(key), []) {
        tracing::warn!(pool, %e, "could not mark the pool's models as unavailable");
    }
    *map.entry(key.into()).or_default() += 1;
    let guard = Closing(key.into());
    drop(map);
    let active = ACTIVE.lock().unwrap();
    if let Some((_, cancelled)) = active.get(pool) {
        cancelled.store(true, Ordering::Release)
    }
    drop(active);
    if std::fs::read_to_string("/var/lib/enzimos-server-ai/config/enzimos/inference.json")
        .is_ok_and(|cfg| cfg.contains(&format!("{POOL_ROOT}/{pool}/{PRIVATE}/")))
        && let Err(e) = stop_inference(|args| storage::run("command-failed", "timeout", args))
    {
        tracing::warn!(pool, %e, "could not stop Local AI");
    }
    let (active, _) = RELEASED
        .wait_timeout_while(ACTIVE.lock().unwrap(), Duration::from_millis(500), |m| {
            m.contains_key(pool)
        })
        .unwrap();
    if active.contains_key(pool) {
        tracing::warn!(pool, "a model is still being read or written");
    }
    guard
}

pub(super) fn choices(apps: &Apps) -> Result<Value, String> {
    let preferred = apps.app_pool_preference().0;
    let disks = storage::inventory::passive();
    let mut pools = Vec::new();
    for p in apps.storage.workloads_checked().map_err(|e| e.1)?.pools {
        let Some(id) = app_pool_id(&p) else { continue };
        if marked(&id) || marked(&p.name) || apps.storage.require_open(&p.name).is_err() {
            continue;
        }
        let (label, fast) =
            storage::smart_pools::workloads::model_home(&p.name).unwrap_or_else(|| {
                (
                    p.name.clone(),
                    !p.disks.is_empty()
                        && p.disks
                            .iter()
                            .all(|id| disks.iter().any(|d| d.id == *id && !d.rotational)),
                )
            });
        pools.push((
            preferred.as_ref() != Some(&p.name),
            !fast,
            json!({"name":p.name,"id":id,"label":label}),
        ));
    }
    pools.sort_by_key(|(other, slow, _)| (*other, *slow));
    Ok(Value::Array(pools.into_iter().map(|(_, _, p)| p).collect()))
}

pub(crate) fn open(state: &StateFiles, params: &Value) -> Result<(OwnedFd, Value), Refusal> {
    let pool = storage::param_str(params, "pool")?;
    let id = storage::param_str(params, "identity")?;
    let hash = storage::param_str(params, "sha")?;
    let model = storage::param_str(params, "model")?;
    let bytes = params["bytes"].as_u64().unwrap_or_default();
    let invalid = || Refusal("app-storage", "Model pool unavailable".into());
    if pool.contains('/')
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b":-".contains(&b))
        || hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || model.is_empty()
        || model.len() > 100
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(invalid());
    }
    if params["cancel"] == true {
        if let Some((_, cancelled)) = ACTIVE.lock().unwrap().get(pool).filter(|a| a.0 == model) {
            cancelled.store(true, Ordering::Release);
        }
        let (client, _) = UnixStream::pair().map_err(|_| invalid())?;
        return Ok((client.into(), json!({})));
    }
    let access = Access::begin(pool, id, model)?;
    if !state
        .workloads_checked()?
        .pools
        .iter()
        .any(|p| p.name == pool && app_pool_id(p).as_deref() == Some(id))
    {
        return Err(invalid());
    }
    state.require_open(pool)?;
    let base = format!("{POOL_ROOT}/{pool}");
    let root = safe_fs::open_dir(Path::new(&base)).map_err(|_| invalid())?;
    let dev = rustix::fs::fstat(&root).map_err(|_| invalid())?.st_dev;
    if dev == rustix::fs::stat(POOL_ROOT).map_err(|_| invalid())?.st_dev || access.cancelled() {
        return Err(invalid());
    }
    let group = nix::unistd::Group::from_name("enzimos-ai-models")
        .ok()
        .flatten()
        .ok_or_else(invalid)?
        .gid
        .as_raw();
    let mut dir = root;
    for name in [PRIVATE, id] {
        let next = safe_fs::ensure_dirs(&dir, Path::new(name), 0o700).map_err(|_| invalid())?;
        let meta = rustix::fs::fstat(&next).map_err(|_| invalid())?;
        if meta.st_uid != 0 || meta.st_mode & 0o022 != 0 || meta.st_dev != dev {
            return Err(invalid());
        }
        safe_fs::own(&next, 0, group, 0o750).map_err(|_| invalid())?;
        File::from(dir).sync_all().map_err(|_| invalid())?;
        dir = next;
    }
    let file = format!("{model}-{hash}.gguf");
    let path = format!("{base}/{PRIVATE}/{id}/{file}");
    let (client, mut stream) = UnixStream::pair().map_err(|_| invalid())?;
    let lock = File::from(dir.try_clone().map_err(|_| invalid())?);
    lock.try_lock()
        .map_err(|_| Refusal("busy", "Another model is being saved".into()))?;
    if params["remove"] == true {
        match safe_fs::remove_file_beneath(&dir, Path::new(&file)) {
            Ok(()) => lock.sync_all().map_err(|_| invalid())?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(_) => return Err(invalid()),
        }
        return Ok((client.into(), json!({})));
    }
    let tmp = ".incoming";
    // A previous power cut can only leave this one staging name.
    match safe_fs::remove_file_beneath(&dir, Path::new(tmp)) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(_) => return Err(invalid()),
    }
    let existing = safe_fs::open_file_beneath(&dir, Path::new(&file)).ok();
    let adopt = existing.is_some();
    if let Some(ref f) = existing {
        let m = f.metadata().map_err(|_| invalid())?;
        if !m.is_file() || m.len() != bytes {
            return Err(invalid());
        }
    } else if params["verify"] == true {
        return Err(invalid());
    }
    let stat = rustix::fs::fstatvfs(&dir).map_err(|_| invalid())?;
    if bytes == 0 || !adopt && bytes > stat.f_bavail.saturating_mul(stat.f_frsize) {
        return Err(Refusal(
            "insufficient-space",
            "Not enough space for the model".into(),
        ));
    }

    let hash = hash.to_owned();
    std::thread::spawn(move || {
        let access = access;
        let _lock = lock;
        let result = (|| -> io::Result<()> {
            stream.set_read_timeout(Some(Duration::from_millis(200)))?;
            let mut buf = vec![0; 1024 * 1024];
            let mut source = if let Some(existing) = existing {
                existing
            } else {
                let mut out = File::from(safe_fs::replace_file(&dir, tmp, 0o600)?);
                let (mut total, mut unsynced) = (0, 0);
                while !access.cancelled() {
                    match stream.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) if total + n as u64 <= bytes => {
                            out.write_all(&buf[..n])?;
                            total += n as u64;
                            unsynced += n;
                            // Cancel cannot interrupt one long sync at the end.
                            if unsynced >= 128 << 20 {
                                out.sync_data()?;
                                unsynced = 0;
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                            ) =>
                        {
                            continue;
                        }
                        _ => return Err(io::Error::other("Transfer interrupted")),
                    }
                }
                if total != bytes || access.cancelled() {
                    return Err(io::Error::other("Model incomplete"));
                }
                let fd = OwnedFd::from(out);
                safe_fs::own(&fd, 0, group, 0o640)?;
                File::from(fd).sync_all()?;
                safe_fs::open_file_beneath(&dir, Path::new(tmp))?
            };
            let mut sha = Sha256::new();
            while !access.cancelled() {
                let n = source.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sha.update(&buf[..n]);
            }
            if access.cancelled() || format!("{:x}", sha.finalize()) != hash {
                return Err(io::Error::other("Model checksum failed"));
            }
            if !adopt {
                rustix::fs::renameat(&dir, tmp, &dir, &file)?;
            }
            _lock.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = safe_fs::remove_file_beneath(&dir, Path::new(tmp));
        }
        drop(dir);
        drop(_lock);
        drop(access);
        let _ = stream.write_all(&[u8::from(result.is_ok())]);
    });
    Ok((client.into(), json!({"path":path,"adopt":adopt})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_stop_releases_the_models_and_restores_the_listener() {
        let mut calls = Vec::new();
        let result = stop_inference(|args| {
            calls.push(args.join(" "));
            if calls.len() == 1 {
                Err(busy())
            } else {
                Ok(String::new())
            }
        });
        assert!(result.is_ok());
        assert!(
            calls[2].ends_with("stop enzimos-server-ai-proxy.socket enzimos-server-ai.service")
        );
        assert!(calls[3].ends_with("start enzimos-server-ai-proxy.socket"));
    }

    #[test]
    fn a_released_pool_does_not_block_the_next_one_of_that_name() {
        std::fs::create_dir_all(fence("")).unwrap();
        let pool = |kind, uuid| -> ManagedPool {
            serde_json::from_value(json!({
                "name":"data","kind":kind,"layout":"single","disks":[],"uuid":uuid
            }))
            .unwrap()
        };
        let (old, new) = (pool("array", ""), pool("btrfs", "2"));
        let id = app_pool_id(&new).unwrap();
        let closing = withdraw(&old);
        forget(&old);
        assert!(Access::begin("data", &id, "m").is_err());
        drop(closing);
        assert!(Access::begin("data", &id, "m").is_err());
        forget(&old);
        assert!(Access::begin("data", &id, "m").is_ok());
        std::fs::remove_dir_all(fence("")).unwrap();
    }
}
