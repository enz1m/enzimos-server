//! Server-wide settings for administrators.

use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{
    RecoveryKeyPrepareRequest, RecoveryKeyReplaceRequest, ServerSettings, TimeZoneRequest,
    TpmBindRequest,
};

use crate::AppState;
use crate::auth::{Admin, Client, LocalAdmin, SignedIn, audit};
use crate::error::{Error, Result};
use crate::system::{Call, Private};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/settings", get(read))
        .route("/settings/factory-reset", post(factory_reset))
        .route("/settings/locale", put(set_locale))
        .route("/settings/ssh", post(ssh))
        .route("/sensors", get(crate::sensors::read))
        .route("/settings/time-zone", put(set_time_zone))
        .route("/settings/tpm", post(bind_tpm))
        .route("/settings/disk-passphrase", post(set_disk_passphrase))
        .route("/settings/recovery-key/check", post(check_recovery_key))
        .route("/settings/recovery-key/prepare", post(prepare_recovery_key))
        .route("/settings/recovery-key/replace", post(replace_recovery_key))
        .route("/settings/logs", get(logs))
        .route("/settings/diagnostics", get(diagnostics))
        .route("/settings/ups/test", post(test_ups))
        .route("/settings/ups", get(ups).put(set_ups))
        .route("/settings/name", get(offline_devices).put(rename))
}

async fn offline_devices(State(state): State<AppState>, _: Admin) -> Result<Json<Vec<String>>> {
    let devices = state
        .store
        .run(|conn| crate::store::devices(conn, None))
        .await?;
    let listeners = state.device_listeners.lock().expect("device streams");
    Ok(Json(
        devices
            .into_iter()
            .filter(|d| {
                !d.features
                    .contains(&enzimos_server_protocol::DeviceFeature::Peer)
                    && !listeners.contains(&d.id)
            })
            .map(|d| format!("{} ({})", d.name, d.account))
            .collect(),
    ))
}

#[derive(serde::Deserialize)]
struct RenameRequest {
    name: String,
}

pub static RENAME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub async fn resume_name(state: &AppState, pki: &crate::tls::Pki) -> Result<()> {
    if let Some(name) = pki.pending_name()? {
        state
            .system
            .call(Call::SetHostname { name: name.clone() })
            .await?;
        pki.publish_name(&name)?;
        if let Some(dir) = &state.console_dir {
            crate::write_file(&dir.join("ca.pem"), &pki.ca_pem()?, 0o644)?;
        }
        pki.finish_name()?;
    }
    Ok(())
}

/// `PUT /api/v1/settings/name`: renames the server. A new CA covers the new name (the old one's
/// name constraints don't); paired devices hear the new name and CA over their connection before
/// the certificate changes. Browsers need the new CA from the reply.
async fn rename(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<RenameRequest>,
) -> Result<Json<serde_json::Value>> {
    let name = req.name.trim().to_ascii_lowercase();
    if !enzimos_server_system::network::valid_hostname(&name) {
        return Err(Error::bad_request(
            "request-invalid",
            "Use lowercase letters, digits and hyphens, such as attic.",
        ));
    }
    tokio::spawn(async move {
        let _guard = RENAME.lock().await;
        let Some(pki) = state.pki.clone() else {
            return Err(Error::internal("no certificates here"));
        };
        let candidate = name.clone();
        if tokio::task::spawn_blocking(move || {
            enzimos_server_system::network::names::taken(&candidate)
        })
        .await
        .map_err(|e| Error::internal(e.to_string()))?
        {
            return Err(Error::new(
                StatusCode::CONFLICT,
                "hostname-used",
                "Name already in use",
            ));
        }
        let identity = crate::tls::Identity {
            hostname: name.clone(),
            ..crate::tls::Identity::current()
        };
        pki.stage_name(&identity, time::OffsetDateTime::now_utc())?;
        resume_name(&state, &pki).await?;
        let ca_pem = pki.ca_pem()?;
        let keys = crate::serve::ServerKeys::load(&pki)?;
        let host = format!("{name}.local");
        let _ = state.updates.send(crate::dashboard::Update::Renamed(
            serde_json::json!({ "name": name, "host": host, "caPem": ca_pem }),
        ));
        // Devices get a moment to take the new CA before the old certificate goes.
        if let Some(certificates) = state.certificates.clone() {
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            certificates.renew_aliases(&pki, &identity)?;
            certificates.set_server(keys);
        }
        audit(
            &state,
            Some(signed_in.account.name),
            "server-rename",
            client,
            "ok",
        )
        .await;
        Ok(Json(
            serde_json::json!({ "name": name, "host": host, "caPem": ca_pem }),
        ))
    })
    .await
    .map_err(Error::internal)?
}

/// `GET /api/v1/settings/ups`: the UPS settings and its state now.
async fn ups(State(state): State<AppState>, _admin: Admin) -> Result<Json<serde_json::Value>> {
    Ok(Json(state.system.query("ups").await?))
}

/// `PUT /api/v1/settings/ups`: changes how the server watches its UPS. The
/// network UPS's password goes straight to the root service.
async fn set_ups(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(params): Json<serde_json::Value>,
) -> Result<Json<serde_json::Value>> {
    let result = state.system.call(Call::ConfigureUps { params }).await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(
        &state,
        Some(signed_in.account.name),
        "ups-set",
        client,
        outcome,
    )
    .await;
    Ok(Json(result?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetRequest {
    hostname: String,
    password: String,
    #[serde(default)]
    apply: bool,
}

async fn factory_reset(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Client(client): Client,
    Json(req): Json<ResetRequest>,
) -> Result<Json<serde_json::Value>> {
    let _guard = RENAME.lock().await;
    let result = async {
        crate::auth::confirm_password(&state, &admin, &client, req.password).await?;
        if req.hostname != crate::config_backup::hostname() {
            return Err(Error::bad_request(
                "hostname-mismatch",
                "Type the exact server name",
            ));
        }
        state
            .system
            .call(Call::FactoryReset {
                hostname: req.hostname,
                apply: req.apply,
            })
            .await
    }
    .await;
    if req.apply {
        tracing::info!(actor=%admin.account.name,accepted=result.is_ok(),"factory reset request");
    }
    audit(
        &state,
        Some(admin.account.name),
        if req.apply {
            "factory-reset"
        } else {
            "factory-reset-preview"
        },
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    Ok(Json(result?))
}

async fn test_ups(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
) -> Result<Json<serde_json::Value>> {
    let result = state.system.call(Call::TestUps).await;
    audit(
        &state,
        Some(admin.account.name),
        "ups-test",
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    Ok(Json(result?))
}

const DIAGNOSTICS_COOLDOWN: Duration = Duration::from_secs(15);
static DIAGNOSTICS_LOCK: LazyLock<tokio::sync::Semaphore> =
    LazyLock::new(|| tokio::sync::Semaphore::new(1));
static DIAGNOSTICS_LAST: LazyLock<Mutex<Option<Instant>>> = LazyLock::new(|| Mutex::new(None));

/// `GET /api/v1/settings/diagnostics`: the anonymised support bundle.
/// Rate-limited to one concurrent build and at most once per 15 seconds.
async fn diagnostics(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
) -> Result<axum::response::Response> {
    use axum::http::{HeaderValue, header};
    use axum::response::IntoResponse;
    let Ok(_permit) = DIAGNOSTICS_LOCK.try_acquire() else {
        return Err(Error::too_many(5));
    };
    {
        let mut last = DIAGNOSTICS_LAST.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if let Some(prev) = *last {
            let elapsed = now.saturating_duration_since(prev);
            if elapsed < DIAGNOSTICS_COOLDOWN {
                let wait = DIAGNOSTICS_COOLDOWN
                    .saturating_sub(elapsed)
                    .as_secs()
                    .max(1);
                return Err(Error::too_many(wait));
            }
        }
        *last = Some(now);
    }
    let answer = state.system.query("diagnostics").await?;
    let data = data_encoding::BASE64
        .decode(answer["data"].as_str().unwrap_or_default().as_bytes())
        .map_err(Error::internal)?;
    let name = answer["name"]
        .as_str()
        .unwrap_or("diagnostics.tar.gz")
        .to_owned();
    audit(
        &state,
        Some(admin.account.name),
        "diagnostics-download",
        client,
        "ok",
    )
    .await;
    let mut response = data.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/gzip"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("attachment; filename=\"{name}\""))
            .map_err(Error::internal)?,
    );
    Ok(response)
}

#[derive(serde::Deserialize)]
struct LogsRequest {
    source: String,
    #[serde(default)]
    lines: Option<u32>,
    #[serde(default)]
    since: Option<String>,
    #[serde(default)]
    search: Option<String>,
}

/// `GET /api/v1/settings/logs?source=…`: the newest lines of one part of the server's journal.
async fn logs(
    State(state): State<AppState>,
    _admin: Admin,
    Query(q): Query<LogsRequest>,
) -> Result<Json<serde_json::Value>> {
    let answer = state
        .system
        .call(Call::Query {
            name: "logs".into(),
            params: serde_json::json!({ "source": q.source, "lines": q.lines.unwrap_or(300), "since": q.since, "search": q.search }),
        })
        .await?;
    Ok(Json(answer))
}

pub(crate) async fn locale(state: &AppState, uid: &str) -> Result<Option<String>> {
    let key = format!("locale:{uid}");
    state
        .store
        .run(move |conn| crate::store::setting(conn, &key))
        .await
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Language {
    locale: String,
}

pub(crate) fn supported_locale(locale: &str) -> bool {
    matches!(locale, "en" | "bn" | "hi" | "id" | "ja" | "ru" | "zh-Hans")
}

async fn set_locale(
    State(state): State<AppState>,
    user: crate::auth::SignedIn,
    Json(req): Json<Language>,
) -> Result<Json<Language>> {
    if !supported_locale(&req.locale) {
        return Err(Error::bad_request(
            "request-invalid",
            "Unsupported language",
        ));
    }
    let key = format!("locale:{}", user.account.uid128);
    let value = req.locale.clone();
    state
        .store
        .run(move |conn| crate::store::set_setting(conn, &key, Some(&value)))
        .await?;
    Ok(Json(req))
}

async fn read(State(state): State<AppState>, Admin(admin): Admin) -> Result<Json<ServerSettings>> {
    let answer = state.system.query("time-zone").await?;
    let mut settings: ServerSettings = serde_json::from_value(answer).map_err(Error::internal)?;
    // A system service from before the query answers it with an error;
    // the settings still load, with the boot unknown.
    if let Ok(boot) = state.system.query("boot-security").await {
        settings.boot_security = serde_json::from_value(boot).unwrap_or_default();
    }
    settings.locale = locale(&state, &admin.account.uid128).await?;
    settings.last_config_backup_at = state
        .store
        .run(|conn| crate::store::setting(conn, "last-config-backup"))
        .await?
        .and_then(|v| v.parse().ok());
    Ok(Json(settings))
}

async fn set_time_zone(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<TimeZoneRequest>,
) -> Result<StatusCode> {
    state
        .system
        .call(Call::SetTimeZone {
            zone: req.time_zone,
        })
        .await?;
    audit(
        &state,
        Some(signed_in.account.name),
        "time-zone-set",
        client,
        "ok",
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Binds the disk's TPM key to this start (after the server asked for its
/// recovery key, such as after turning on Secure Boot). The recovery key
/// goes straight to the root service; it is neither logged nor stored.
async fn bind_tpm(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    Json(req): Json<TpmBindRequest>,
) -> Result<StatusCode> {
    let result = state
        .system
        .call(Call::BindTpm {
            recovery_key: Private(req.recovery_key),
        })
        .await;
    audit(
        &state,
        Some(signed_in.account.name),
        "tpm-bind",
        client,
        if result.is_ok() { "ok" } else { "refused" },
    )
    .await;
    result?;
    Ok(StatusCode::NO_CONTENT)
}

/// One step with the system disk's recovery key. Keys go straight to the
/// root service and are neither logged nor stored.
async fn recovery_key(
    state: &AppState,
    signed_in: SignedIn,
    client: String,
    action: &'static str,
    event: &'static str,
    mut params: serde_json::Value,
) -> Result<serde_json::Value> {
    params["actor"] = signed_in.account.name.as_str().into();
    params["sessionId"] = data_encoding::HEXLOWER.encode(&signed_in.token_hash).into();
    let result = state
        .system
        .call(Call::RecoveryKey {
            action,
            params: Private(params),
        })
        .await;
    let outcome = if result.is_ok() { "ok" } else { "refused" };
    audit(state, Some(signed_in.account.name), event, client, outcome).await;
    result
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiskPassphrase {
    password: String,
    recovery_key: String,
    passphrase: String,
    confirmation: String,
}

async fn set_disk_passphrase(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Client(client): Client,
    Json(req): Json<DiskPassphrase>,
) -> Result<StatusCode> {
    crate::auth::confirm_password(&state, &admin, &client, req.password).await?;
    let params = serde_json::json!({ "recoveryKey": req.recovery_key, "passphrase": req.passphrase, "confirmation": req.confirmation });
    recovery_key(
        &state,
        admin,
        client,
        "passphrase",
        "disk-passphrase",
        params,
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn check_recovery_key(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Client(client): Client,
    Json(req): Json<TpmBindRequest>,
) -> Result<StatusCode> {
    let params = serde_json::json!({ "recoveryKey": req.recovery_key });
    recovery_key(&state, admin, client, "check", "recovery-key-check", params).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Makes a new recovery key and shows it once. The disk keeps its key until
/// the new one is confirmed.
async fn prepare_recovery_key(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Client(client): Client,
    Json(req): Json<RecoveryKeyPrepareRequest>,
) -> Result<Json<serde_json::Value>> {
    crate::auth::confirm_password(&state, &admin, &client, req.password).await?;
    let params = serde_json::json!({ "recoveryKey": req.recovery_key });
    let event = "recovery-key-prepare";
    recovery_key(&state, admin, client, "prepare", event, params)
        .await
        .map(Json)
}

async fn replace_recovery_key(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Client(client): Client,
    Json(req): Json<RecoveryKeyReplaceRequest>,
) -> Result<StatusCode> {
    let params = serde_json::json!({ "lastGroups": req.last_groups });
    let event = "recovery-key-replace";
    let name = admin.account.name.clone();
    let result = recovery_key(&state, admin, client, "replace", event, params).await;
    if result
        .as_ref()
        .err()
        .is_none_or(|e| e.code == "old-key-kept")
    {
        let title = "The disk has a new recovery key";
        let body =
            format!("{name} made it in Settings. Keys written down before may no longer work.");
        crate::auth::way_back::tell(&state, title, body).await;
    }
    result.map(|_| StatusCode::NO_CONTENT)
}

pub(crate) static SSH_ACCESS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Tells the root service which accounts exist. It holds some SSH keys back
/// after a start until it knows.
pub(crate) async fn name_ssh_accounts(state: &AppState) -> Result<()> {
    let _guard = SSH_ACCESS.lock().await;
    let users = state.store.run(|db| crate::store::accounts(db)).await?;
    let uids: Vec<_> = users.into_iter().map(|r| r.uid128).collect();
    let request = serde_json::json!({"action":"accounts","uids":uids});
    state.system.call(Call::Ssh(request)).await.map(drop)
}

async fn ssh(
    State(state): State<AppState>,
    Admin(admin): Admin,
    Client(client): Client,
    Json(mut input): Json<serde_json::Value>,
) -> Result<impl axum::response::IntoResponse> {
    let _guard = SSH_ACCESS.lock().await;
    let users = state.store.run(|db| crate::store::accounts(db)).await?;
    let action = match input["action"].as_str() {
        Some("list") => None,
        Some("add") => {
            let row = users
                .iter()
                .find(|r| !r.disabled && input["user"] == r.name)
                .ok_or_else(|| Error::bad_request("request-invalid", "Choose a server account"))?;
            input["uid"] = row.uid128.clone().into();
            Some("ssh-key-add")
        }
        Some("remove") => Some("ssh-key-remove"),
        Some("configure") => Some("ssh-configure"),
        _ => return Err(Error::bad_request("request-invalid", "Unknown SSH action")),
    };
    let result = state.system.call(Call::Ssh(input)).await;
    if let Some(action) = action {
        audit(
            &state,
            Some(admin.account.name),
            action,
            client,
            if result.is_ok() { "ok" } else { "failed" },
        )
        .await;
    }
    let mut reply = result?;
    reply["users"] = serde_json::json!(
        users
            .into_iter()
            .filter(|r| !r.disabled)
            .map(|r| r.name)
            .collect::<Vec<_>>()
    );
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(reply),
    ))
}
