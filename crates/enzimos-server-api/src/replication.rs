//! No raw peer identity, stream path or transport scope comes from JSON.
use crate::{
    AppState,
    auth::Admin,
    devices::DeviceAuth,
    error::{Error, Result},
    peers::open_paired,
    store,
    system::Call,
};
use axum::{Json, Router, extract::State, http::header, response::IntoResponse, routing::post};
use enzimos_server_client::{
    Paired,
    client::{Line, fingerprint},
};
use enzimos_server_protocol::Role;
use serde_json::{Value, json};
// One 256 KiB binary frame becomes 349,528 bytes in base64. Reserve 4 KiB
// for the closed transfer envelope. Keep the 64 KiB dashboard limit.
const PEER_BODY_LIMIT: usize = (256usize * 1024).div_ceil(3) * 4 + 4096;
pub fn routes() -> Router<AppState> {
    Router::new().route("/replication", post(admin)).route(
        "/peer/replication",
        post(incoming).layer(axum::extract::DefaultBodyLimit::max(PEER_BODY_LIMIT)),
    )
}
fn denied() -> Error {
    Error::forbidden("A current linked server is required")
}
async fn link(
    state: &AppState,
    peer: Option<&str>,
    device: Option<&str>,
) -> Result<(String, Paired)> {
    let peer = peer.map(str::to_owned);
    let device = device.map(str::to_owned);
    let (row, cert) = state
        .store
        .run(move |conn| {
            let row = store::peers(conn)?
                .into_iter()
                .find(|p| {
                    peer.as_ref().is_some_and(|id| id == &p.id)
                        || device.as_ref().is_some_and(|id| id == &p.device_id)
                })
                .ok_or_else(denied)?;
            let d = store::device(conn, &row.device_id)?
                .filter(store::DeviceRow::is_linked_server)
                .ok_or_else(denied)?;
            if !store::account_by_id(conn, d.account_id)?
                .is_some_and(|a| !a.disabled && a.role == Role::Admin)
            {
                return Err(denied());
            }
            Ok((row, d.cert_sha256))
        })
        .await?;
    let paired = open_paired(state, &row)?;
    let identity = json!({"peer":row.id,"device":row.device_id,"certificate":data_encoding::HEXLOWER.encode(&cert),
        "local_ca":state.pki.as_ref().ok_or_else(denied)?.ca_fingerprint()?,
        "client_certificate":fingerprint(&paired.certificate).map_err(|_|denied())?,
        "remote_ca":fingerprint(&paired.ca_pem).map_err(|_|denied())?});
    Ok((identity.to_string(), paired))
}
async fn local(state: &AppState, scope: &str, identity: String, request: Value) -> Result<Value> {
    state
        .system
        .call(Call::Replication {
            scope: scope.into(),
            identity,
            request,
        })
        .await
}
pub async fn fence(state: &AppState, device: &str) -> Result<()> {
    local(state, "fence", device.into(), json!({"action":"unlink"}))
        .await
        .map(drop)
}
async fn incoming(
    State(state): State<AppState>,
    auth: DeviceAuth,
    Json(v): Json<Value>,
) -> Result<impl IntoResponse> {
    auth.require_linked_server()?;
    let (identity, _) = link(&state, None, Some(&auth.device.id)).await?;
    let result = local(&state, "peer", identity, v).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}
async fn admin(
    State(state): State<AppState>,
    _admin: Admin,
    Json(v): Json<Value>,
) -> Result<impl IntoResponse> {
    let out = if matches!(v["action"].as_str(), Some("list" | "clone" | "prune")) {
        local(&state, "admin", String::new(), v).await?
    } else {
        let (identity, paired) = link(&state, v["peer"].as_str(), None).await?;
        if v["action"] == "offers" {
            remote(&paired, json!({"action":"offers"})).await?
        } else {
            local(&state, "admin", identity, v).await?
        }
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(out)))
}

use std::time::Duration;
use tokio::time::timeout;
async fn remote(paired: &Paired, body: Value) -> Result<Value> {
    ask(paired, &mut None, body).await
}
/// Opens `line` for the first request and keeps it for the next ones.
async fn ask(paired: &Paired, line: &mut Option<Line>, body: Value) -> Result<Value> {
    use http_body_util::{BodyExt, Limited};
    // A disk that sleeps or is busy can keep a step of a copy waiting.
    let limit = match body["action"].as_str() {
        Some("offers" | "grant" | "withdraw") => 12,
        _ => 60,
    };
    timeout(Duration::from_secs(limit), async {
        let line = match line {
            Some(line) => line,
            None => {
                let client = paired.client().map_err(|_| denied())?;
                line.insert(client.open().await.map_err(|_| denied())?)
            }
        };
        let response = line
            .send(
                "POST",
                "/api/v1/peer/replication",
                Some(serde_json::to_vec(&body).map_err(|_| denied())?),
            )
            .await
            .map_err(|_| denied())?;
        if !response.status().is_success() {
            return Err(denied());
        }
        let bytes = Limited::new(response.into_body(), 128 * 1024)
            .collect()
            .await
            .map_err(|_| denied())?
            .to_bytes();
        serde_json::from_slice(&bytes).map_err(|_| denied())
    })
    .await
    .map_err(|_| denied())?
}
struct Sender<'a> {
    state: &'a AppState,
    peer: &'a str,
    identity: &'a str,
    paired: &'a Paired,
    job: &'a Value,
    bytes: std::sync::atomic::AtomicU64,
}
impl Sender<'_> {
    async fn call(&self, mut req: Value) -> Result<Value> {
        req["id"] = self.job["id"].clone();
        if matches!(req["action"].as_str(), Some("ack" | "failure")) {
            req["bytes"] = json!(self.bytes.load(std::sync::atomic::Ordering::Relaxed));
        }
        local(self.state, "worker", self.identity.into(), req).await
    }
    async fn current(&self) -> Result<()> {
        if link(self.state, Some(self.peer), None).await?.0 != self.identity {
            return Err(denied());
        }
        Ok(())
    }
    async fn transmit(&self, tx: &Value, target: &Value) -> Result<Value> {
        let ready = remote(
            self.paired,
            json!({"action":"begin","target":target,"tx":tx}),
        )
        .await?;
        if ready["receipt"] == *tx || ready["challenge"].is_string() {
            return Ok(ready);
        }
        self.call(json!({"action":"start","tx":tx,"token":ready["token"]}))
            .await?;
        // Whether there is more to read. The last read gives up the source.
        let open = tokio::sync::Mutex::new(true);
        // Reads the next pieces while one is on its way.
        let (ahead, mut pieces) = tokio::sync::mpsc::channel(2);
        let read = async {
            for seq in 0..u64::MAX {
                let mut open = open.lock().await;
                let data = self
                    .call(json!({"action":"read","seq":seq,"tx":tx}))
                    .await?;
                *open = !data.as_str().ok_or_else(denied)?.is_empty();
                if !*open {
                    drop(ahead);
                    return Ok(seq);
                }
                drop(open);
                ahead.send((seq, data)).await.map_err(|_| denied())?;
            }
            Err(denied())
        };
        let write = async {
            let mut line = None;
            while let Some((seq, data)) = pieces.recv().await {
                let frame = data.as_str().unwrap_or_default();
                let bytes = frame.trim_end_matches('=').len() * 3 / 4;
                ask(
                    self.paired,
                    &mut line,
                    json!({"action":"write","seq":seq,"target":target,"tx":tx,"data":data}),
                )
                .await?;
                self.bytes
                    .fetch_add(bytes as u64, std::sync::atomic::Ordering::Relaxed);
            }
            Ok(())
        };
        let copy = async { tokio::try_join!(read, write).map(|(seq, ())| seq) };
        let beat = async {
            let mut line = None;
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                self.current().await?;
                let beat = self.call(json!({"action":"heartbeat","tx":tx})).await;
                // It is refused once the last read has given up the source.
                if beat.is_err() && *open.lock().await {
                    return Err(denied());
                }
                ask(
                    self.paired,
                    &mut line,
                    json!({"action":"heartbeat","target":target,"tx":tx}),
                )
                .await?;
            }
        };
        // A heartbeat during final receive would reject a healthy transfer.
        // The receiver still enforces its own deadline and final grant check.
        let seq = tokio::select! {result=copy=>result?,result=beat=>return result};
        self.current().await?;
        remote(
            self.paired,
            json!({"action":"write","seq":seq,"target":target,"tx":tx,"data":""}),
        )
        .await
    }
    async fn run(&self) -> Result<()> {
        self.current().await?;
        let grant = remote(
            self.paired,
            json!({"action":"grant","generation":self.job["generation"]}),
        )
        .await?;
        let tx = self.call(json!({"action":"prepare","grant":grant})).await?;
        let result = self.transmit(&tx, &grant["target"]).await?;
        let receipt = if result["receipt"] == tx {
            result
        } else {
            self.current().await?;
            let mut permit = self
                .call(json!({"action":"permit","tx":tx,"challenge":result["challenge"]}))
                .await?;
            permit["action"] = json!("publish");
            remote(self.paired, permit).await?
        };
        self.current().await?;
        self.call(json!({"action":"ack","tx":tx,"receipt":receipt["receipt"]}))
            .await?;
        Ok(())
    }
}
async fn round(state: &AppState) -> Result<()> {
    let peers = state.store.run(|conn| store::peers(conn)).await?;
    for row in peers {
        let Ok((identity, paired)) = link(state, Some(&row.id), None).await else {
            continue;
        };
        let jobs = local(state, "worker", identity.clone(), json!({"action":"due"})).await?;
        for job in jobs.as_array().ok_or_else(denied)? {
            let sender = Sender {
                state,
                peer: &row.id,
                identity: &identity,
                paired: &paired,
                bytes: Default::default(),
                job,
            };
            if !matches!(
                timeout(Duration::from_secs(6 * 3600), sender.run()).await,
                Ok(Ok(()))
            ) {
                let _ = sender.call(json!({"action":"failure"})).await;
            }
        }
    }
    Ok(())
}
async fn notices(state: &AppState) -> Result<()> {
    use enzimos_server_protocol::NotificationLevel;
    let list = local(state, "admin", String::new(), json!({"action":"list"})).await?;
    for j in list["jobs"].as_array().ok_or_else(denied)? {
        let key = format!("replication:{}", j["id"].as_str().ok_or_else(denied)?);
        let status = j["status"].as_str().ok_or_else(denied)?;
        let lag = j["lastSuccess"]
            .as_i64()
            .map(|t| state.now().saturating_sub(t));
        let label = if status.contains("behind") || status.contains("interrupted") {
            status
        } else if lag.is_some_and(|s| s > 7 * 86400) && j["enabled"] == true {
            "The last verified recovery point is over seven days old."
        } else if status == "Verified" {
            "Verified"
        } else {
            continue;
        };
        let lookup = key.clone();
        let old = state
            .store
            .run(move |conn| store::setting(conn, &lookup))
            .await?;
        if old.as_deref() == Some(label) {
            continue;
        }
        let success = label == "Verified";
        let peer = j["peer"].as_str().unwrap_or_default().to_owned();
        let name = state
            .store
            .run(move |conn| store::peer(conn, &peer))
            .await?
            .map(|p| p.name)
            .unwrap_or_else(|| "unlinked server".into());
        let title = format!(
            "Replication to {name} · {}",
            j["source"]["dataset"].as_str().unwrap_or_default()
        );
        if !success || old.is_some() {
            crate::dashboard::condition(
                state,
                "replication",
                &key,
                if success {
                    NotificationLevel::Success
                } else {
                    NotificationLevel::Warning
                },
                title,
                label.into(),
            )
            .await?;
        }
        let value = label.to_owned();
        state
            .store
            .run(move |conn| store::set_setting(conn, &key, Some(&value)))
            .await?;
    }
    Ok(())
}
pub fn spawn(state: AppState) {
    let control = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let _ = propagate_fences(&control).await;
        }
    });
    let watch = state.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let _ = notices(&watch).await;
        }
    });
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let _ = round(&state).await;
        }
    });
}
async fn propagate_fences(state: &AppState) -> Result<()> {
    for row in state.store.run(|conn| store::peers(conn)).await? {
        let Ok((identity, paired)) = link(state, Some(&row.id), None).await else {
            continue;
        };
        let list = local(
            state,
            "worker",
            identity.clone(),
            json!({"action":"fences"}),
        )
        .await?;
        for request in list.as_array().ok_or_else(denied)? {
            if let Ok(confirmed) = remote(&paired, request.clone()).await {
                local(
                    state,
                    "worker",
                    identity.clone(),
                    json!({"action":"fenced","id":request["id"],"confirmed":confirmed}),
                )
                .await?;
            }
        }
    }
    Ok(())
}
