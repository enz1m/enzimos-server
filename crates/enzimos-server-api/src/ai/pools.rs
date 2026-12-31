use super::*;
use serde_json::json;
use std::io::Read;
use std::os::{fd::OwnedFd, unix::net::UnixStream};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Pool {
    pub id: String,
    pub name: String,
    pub label: String,
    #[serde(default)]
    pub(super) original: Option<String>,
}

pub(super) async fn target(state: &AppState) -> Result<Option<Pool>> {
    if !state.ai.pool_models.load(Ordering::Acquire) {
        return Ok(None);
    }
    Ok(choices(state).await?.into_iter().next())
}
async fn choices(state: &AppState) -> Result<Vec<Pool>> {
    let pools = state
        .system
        .call(crate::system::Call::AppBackup(
            json!({"action":"model-pools"}),
        ))
        .await?;
    serde_json::from_value(pools).map_err(Error::internal)
}

impl Pool {
    pub(super) fn closed(&self) -> bool {
        let root = Path::new("/run/enzimos-server-ai-fence");
        root.join(&self.id).exists() || root.join(&self.name).exists()
    }
}

pub(super) async fn supported(state: &AppState, cfg: &StoredConfig) -> bool {
    !cfg.pools.is_empty()
        && answered_models(state).await.is_some()
        && state.ai.pool_models.load(Ordering::Acquire)
}

// An older settings writer preserves model paths but can omit the placement map.
pub(super) async fn placements(state: &AppState, cfg: &mut StoredConfig) {
    let mut available = None;
    for (id, path) in cfg
        .installed_catalogue
        .iter()
        .chain(cfg.custom_models.iter().map(|(id, m)| (id, &m.path)))
    {
        if cfg.pools.contains_key(id) {
            continue;
        }
        let Some(rel) = path.strip_prefix("/srv/pools/") else {
            continue;
        };
        let parts: Vec<_> = rel.split('/').collect();
        let [name, ".enzimos-models", identity, _] = parts.as_slice() else {
            continue;
        };
        if available.is_none() {
            available = Some(choices(state).await.unwrap_or_default());
        }
        let pool = available
            .iter()
            .flatten()
            .find(|p| p.id == *identity && p.name == *name)
            .cloned()
            .unwrap_or_else(|| Pool {
                id: identity.to_string(),
                name: name.to_string(),
                label: name.to_string(),
                original: None,
            });
        cfg.pools.insert(id.clone(), pool);
    }
}

pub async fn resume(state: AppState) {
    let Ok(cfg) = load_config(&state).await else {
        return;
    };
    if cfg.pending.is_empty() && cfg.pools.is_empty() {
        return;
    }
    let _ = ready(&state, &cfg).await;
}

// Inference omits missing files at startup. Restore its registry on first use
// after unlock, before advertising a model or dispatching a request to it.
pub(super) async fn ready(state: &AppState, cfg: &StoredConfig) -> Option<Vec<LiveModel>> {
    let mut live = answered_models(state).await?;
    if !state.ai.pool_models.load(Ordering::Acquire) {
        if live.iter().any(|m| cfg.pools.contains_key(&m.id)) {
            live.retain(|m| !cfg.pools.contains_key(&m.id));
            if let Ok(_guard) = state.ai.config_update.try_lock() {
                let saved = load_config(state).await.ok()?;
                let hw = state.ai.detect_hardware_cached(false).await.ok()?;
                sync_inference_config(state, &saved, &hw).await.ok()?;
            }
        }
        return Some(live);
    }
    for (id, pool) in &cfg.pending {
        let Ok(sha) = digest(cfg, id) else { continue };
        let path = format!(
            "/srv/pools/{}/.enzimos-models/{}/{id}-{sha}.gguf",
            pool.name, pool.id
        );
        if pool.closed()
            || !Path::new(&path).is_file()
            || state.ai.downloads.lock().unwrap().contains_key(id)
        {
            continue;
        }
        let _ = transfer(state, id, pool.clone(), current(cfg, id).cloned(), true).await;
    }
    if cfg.pools.is_empty() {
        return Some(live);
    }
    let present = |id: &str| {
        !cfg.pools[id].closed() && current(cfg, id).is_some_and(|p| Path::new(p).is_file())
    };
    live.retain(|m| !cfg.pools.contains_key(&m.id) || present(&m.id));
    if cfg
        .pools
        .keys()
        .any(|id| present(id) && !live.iter().any(|m| &m.id == id))
    {
        // Settings handlers can already hold this lock while building a reply.
        if let Ok(_guard) = state.ai.config_update.try_lock() {
            let saved = load_config(state).await.ok()?;
            let hw = state.ai.detect_hardware_cached(false).await.ok()?;
            if sync_inference_config(state, &saved, &hw).await.is_ok() {
                live = answered_models(state).await?;
            }
        }
    }
    if cfg
        .pools
        .iter()
        .any(|(id, p)| p.original.is_some() && present(id))
    {
        spawn_deferred_reload(state.clone());
    }
    Some(live)
}

fn conflict() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "app-storage",
        "Model storage changed. Reopen Local AI.",
    )
}

fn digest<'a>(cfg: &'a StoredConfig, id: &str) -> Result<&'a str> {
    CATALOGUE
        .iter()
        .find(|s| s.id == id)
        .map(|s| s.sha256)
        .or_else(|| cfg.custom_models.get(id).map(|m| m.sha256.as_str()))
        .filter(|s| is_hex64(s))
        .ok_or_else(conflict)
}
pub(super) fn current<'a>(cfg: &'a StoredConfig, id: &str) -> Option<&'a String> {
    cfg.installed_catalogue
        .get(id)
        .or_else(|| cfg.custom_models.get(id).map(|m| &m.path))
}

impl Pool {
    async fn stream(
        &self,
        state: &AppState,
        id: &str,
        sha: &str,
        size: u64,
        action: &str,
    ) -> Result<(UnixStream, String, bool)> {
        let (fd,reply)=state.system.open_file("","model",json!({
            "pool":self.name,"identity":self.id,"model":id,"sha":sha,"bytes":size,"remove":action=="remove","verify":action=="verify","cancel":action=="cancel"
        })).await?;
        Ok((
            UnixStream::from(fd),
            reply["path"].as_str().unwrap_or_default().into(),
            reply["adopt"] == true,
        ))
    }
}

/// Stops the copy or its check at the reader.
pub(super) async fn cancel(state: &AppState, id: &str) {
    if let Ok(cfg) = load_config(state).await
        && let Some(pool) = cfg.pending.get(id)
        && let Ok(sha) = digest(&cfg, id)
    {
        let _ = pool.stream(state, id, sha, 0, "cancel").await;
    }
}

/// The model for a request that names none. The service can still have a
/// default this server no longer offers.
pub(super) async fn fallback(state: &AppState, cfg: &StoredConfig) -> Result<String> {
    ready(state, cfg)
        .await
        .into_iter()
        .flatten()
        .map(|m| m.id)
        .find(|id| current(cfg, id).is_some())
        .ok_or_else(unavailable)
}

pub(super) async fn remove(state: &AppState, cfg: &StoredConfig, id: &str) -> Result<()> {
    if let Some(pool) = cfg.pools.get(id) {
        pool.stream(state, id, digest(cfg, id)?, 0, "remove")
            .await?;
        if let Some(path) = &pool.original {
            unlink(state, path)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Move {
    identity: String,
}

pub(super) async fn move_model(
    State(state): State<AppState>,
    _admin: Admin,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<Move>,
) -> Result<Json<AiOverview>> {
    answered_models(&state).await.ok_or_else(unavailable)?;
    let target = target(&state)
        .await?
        .filter(|t| t.id == req.identity)
        .ok_or_else(conflict)?;
    let cfg = load_config(&state).await?;
    let path = current(&cfg, &id)
        .filter(|p| Path::new(p).parent() == Some(&state.ai.models_dir))
        .ok_or_else(conflict)?;
    transfer(&state, &id, target, Some(path.clone()), false).await?;
    Ok(Json(build_overview(&state).await?))
}

pub(super) async fn transfer(
    state: &AppState,
    id: &str,
    mut pool: Pool,
    source: Option<String>,
    verify: bool,
) -> Result<()> {
    let _guard = if verify {
        state.ai.config_update.try_lock().map_err(|_| conflict())?
    } else {
        state.ai.config_update.lock().await
    };
    let mut cfg = load_config(state).await?;
    if current(&cfg, id) != source.as_ref() {
        return Err(conflict());
    }
    let sha = digest(&cfg, id)?.to_owned();
    let spec = CATALOGUE.iter().find(|s| s.id == id);
    let bytes = match &source {
        Some(path) => std::fs::metadata(path).map_err(Error::internal)?.len(),
        None => spec.ok_or_else(conflict)?.size_bytes,
    };
    if verify && !cfg.pending.get(id).is_some_and(|p| p.id == pool.id) {
        return Err(conflict());
    }
    if state
        .ai
        .downloads
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|job| job.progress.status != "failed")
    {
        return Err(conflict());
    }
    let (socket, path, adopt) = pool
        .stream(
            state,
            id,
            &sha,
            bytes,
            if verify { "verify" } else { "write" },
        )
        .await?;
    if !verify {
        cfg.pending.insert(id.to_owned(), pool.clone());
        save_config(state, &cfg).await?;
    }
    let writer = socket.try_clone().map_err(Error::internal)?;
    let cancelled = Arc::new(AtomicBool::new(false));
    {
        let mut jobs = state.ai.downloads.lock().expect("ai lock");
        if jobs
            .get(id)
            .is_some_and(|job| job.progress.status != "failed")
        {
            return Err(conflict());
        }
        jobs.insert(
            id.to_owned(),
            ActiveDownload {
                progress: AiDownloadProgress {
                    downloaded_bytes: 0,
                    total_bytes: bytes,
                    status: "downloading".into(),
                    error: None,
                },
                cancelled: cancelled.clone(),
            },
        );
    }
    let id = id.to_owned();
    let state = state.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            if !adopt {
                let file = std::fs::File::from(OwnedFd::from(writer));
                download_file(
                    &state,
                    &id,
                    spec.map_or("", |s| s.url),
                    file,
                    bytes,
                    cancelled.clone(),
                    source.clone(),
                )
                .await
                .map_err(|why| Error::bad_request("download-failed", why))?;
            }
            if let Some(job) = state.ai.downloads.lock().unwrap().get_mut(&id)
                && !cancelled.load(Ordering::Acquire)
            {
                job.progress.status = "verifying".into()
            }
            verified(socket).await?;
            let hw = state.ai.detect_hardware_cached(false).await?;
            let _guard = state.ai.config_update.lock().await;
            let mut cfg = load_config(&state).await?;
            if cancelled.load(Ordering::Acquire)
                || pool.closed()
                || !cfg.pending.get(&id).is_some_and(|p| p.id == pool.id)
                || current(&cfg, &id) != source.as_ref()
                || !Path::new(&path).is_file()
                || digest(&cfg, &id)? != sha
            {
                return Err(conflict());
            }
            if let Some(model) = cfg.custom_models.get_mut(&id) {
                model.path = path.clone()
            } else {
                cfg.keep_default(&id);
                cfg.installed_catalogue.insert(id.clone(), path.clone());
            }
            cfg.pending.remove(&id);
            pool.original = source;
            cfg.pools.insert(id.clone(), pool);
            sync_inference_config(&state, &cfg, &hw).await?;
            let commit = state.ai.publication.lock().await;
            if cancelled.load(Ordering::Acquire) {
                drop(commit);
                sync_inference_config(&state, &load_config(&state).await?, &hw).await?;
                return Err(conflict());
            }
            if !state.ai.pool_models.load(Ordering::Acquire) || cfg.pools[&id].closed() {
                return Err(conflict());
            }
            save_config(&state, &cfg).await?;
            state.ai.downloads.lock().unwrap().remove(&id);
            drop(commit);
            retire(&state, &mut cfg, &id).await
        }
        .await;
        let mut jobs = state.ai.downloads.lock().unwrap();
        if !jobs
            .get(&id)
            .is_some_and(|job| Arc::ptr_eq(&job.cancelled, &cancelled))
        {
            return;
        }
        if let Err(e) = result
            && !cancelled.load(Ordering::Relaxed)
        {
            if let Some(job) = jobs.get_mut(&id) {
                job.progress.status = "failed".into();
                job.progress.error = Some(e.message);
            }
        } else {
            jobs.remove(&id);
        }
    });
    Ok(())
}

// The saved registration is the commit point. A restart can finish the unlink.
async fn retire(state: &AppState, cfg: &mut StoredConfig, id: &str) -> Result<()> {
    if state.ai.sync_note().is_some() || !current(cfg, id).is_some_and(|p| Path::new(p).is_file()) {
        return Ok(());
    }
    let Some(pool) = cfg.pools.get_mut(id) else {
        return Ok(());
    };
    let Some(old) = pool.original.take() else {
        return Ok(());
    };
    unlink(state, &old)?;
    save_config(state, cfg).await
}

fn unlink(state: &AppState, old: &str) -> Result<()> {
    if Path::new(&old).parent() != Some(&state.ai.models_dir) {
        return Err(conflict());
    }
    match std::fs::remove_file(old) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(Error::internal(e)),
    }
    Ok(())
}

async fn verified(mut socket: UnixStream) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        socket.shutdown(std::net::Shutdown::Write)?;
        let mut answer = [0];
        socket.read_exact(&mut answer)?;
        if answer != [1] {
            return Err(std::io::Error::other("Model copy failed verification"));
        }
        Ok(())
    })
    .await
    .map_err(Error::internal)?
    .map_err(Error::internal)
}

// After a crash or a deferred reload, verify again outside the configuration lock.
pub(super) async fn recover(state: &AppState) {
    let Ok(cfg) = load_config(state).await else {
        return;
    };
    for (id, pool) in &cfg.pools {
        if pool.closed() || pool.original.is_none() {
            continue;
        }
        let Ok(sha) = digest(&cfg, id) else { continue };
        let Some(bytes) = current(&cfg, id)
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
        else {
            continue;
        };
        let Ok((socket, path, true)) = pool.stream(state, id, sha, bytes, "verify").await else {
            continue;
        };
        if current(&cfg, id) != Some(&path) || verified(socket).await.is_err() {
            continue;
        }
        let _guard = state.ai.config_update.lock().await;
        let Ok(mut saved) = load_config(state).await else {
            continue;
        };
        if current(&saved, id) == current(&cfg, id) && digest(&saved, id).ok() == Some(sha) {
            let _ = retire(state, &mut saved, id).await;
        }
    }
}
