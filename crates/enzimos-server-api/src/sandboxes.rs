//! Sandboxes for coding agents: the calls of the Developer page. They go to
//! `dev.enzim.Sandboxes1`, which keeps to the limits but doesn't ask who
//! calls, so everything here is for administrators.

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use enzimos_server_protocol::{
    Sandbox, SandboxChange, SandboxCreate, SandboxCreated, SandboxKeyAdd, SandboxKeyRemove,
    SandboxLimits, SandboxLoads, SandboxPort, SandboxSsh, SandboxesOverview,
};
use serde::Deserialize;
use serde_json::json;

use crate::AppState;
use crate::auth::{Admin, Client, LocalAdmin, audit};
use crate::error::{Error, Result};
use crate::{sandbox_pages, sandbox_ssh, sandbox_terminal as terminal, store};

/// Whether this server has sandboxes to give.
pub(crate) const AVAILABLE: bool = false;

pub fn routes() -> Router<AppState> {
    if !AVAILABLE {
        return Router::new();
    }
    Router::new()
        .route("/sandboxes", get(overview).post(create))
        .route("/sandboxes/settings", put(configure))
        .route("/sandboxes/off", post(turn_off))
        .route("/sandboxes/stop", post(stop_all))
        .route("/sandboxes/delete", post(delete_all))
        .route("/sandboxes/image", post(fetch_image))
        .route("/sandboxes/{id}", put(change).delete(delete))
        .route("/sandboxes/{id}/loads", get(loads))
        .route("/sandboxes/{id}/ports", get(ports))
        .route(
            "/sandboxes/{id}/ports/{port}/open",
            post(sandbox_pages::open),
        )
        .route("/sandboxes/{id}/ssh", get(ssh))
        .route("/sandboxes/{id}/keys", post(add_key))
        .route("/sandboxes/{id}/keys/remove", post(remove_key))
        .route("/sandboxes/{id}/start", post(start))
        .route("/sandboxes/{id}/stop", post(stop))
        .route(
            "/sandboxes/{id}/terminal",
            get(terminal::open).post(terminal::ticket),
        )
}

#[zbus::proxy(
    interface = "dev.enzim.Sandboxes1",
    default_service = "dev.enzim.Sandboxes1",
    default_path = "/dev/enzim/Sandboxes1"
)]
pub(crate) trait Sandboxes {
    fn overview(&self) -> zbus::Result<String>;
    fn configure(&self, limits: &str) -> zbus::Result<()>;
    fn turn_off(&self) -> zbus::Result<()>;
    fn delete_all(&self) -> zbus::Result<()>;
    fn fetch_image(&self) -> zbus::Result<()>;
    fn create(&self, wish: &str) -> zbus::Result<String>;
    fn start(&self, id: &str) -> zbus::Result<()>;
    fn stop(&self, id: &str) -> zbus::Result<()>;
    fn stop_all(&self) -> zbus::Result<()>;
    fn delete(&self, id: &str) -> zbus::Result<()>;
    fn set_span(&self, id: &str, span: &str) -> zbus::Result<()>;
    fn set_reach(&self, id: &str, reach: &str) -> zbus::Result<()>;
    fn set_size(&self, id: &str, size: &str) -> zbus::Result<()>;
    fn loads(&self, id: &str) -> zbus::Result<String>;
    fn ports(&self, id: &str) -> zbus::Result<String>;
    fn open_terminal(&self, id: &str, rows: u16, columns: u16) -> zbus::Result<zbus::OwnedFd>;
    fn connect(&self, id: &str, port: u16) -> zbus::Result<zbus::OwnedFd>;
    fn add_key(&self, id: &str, key: &str, account: &str) -> zbus::Result<()>;
    fn forget_accounts(&self, accounts: &[&str]) -> zbus::Result<()>;
    fn remove_key(&self, id: &str, fingerprint: &str) -> zbus::Result<()>;
    fn touch(&self, id: &str) -> zbus::Result<()>;
}

static BUS: tokio::sync::OnceCell<zbus::Connection> = tokio::sync::OnceCell::const_new();

pub(crate) async fn bus() -> Result<&'static zbus::Connection> {
    BUS.get_or_try_init(zbus::Connection::system)
        .await
        .map_err(|e| Error::internal(format_args!("system bus: {e}")))
}

pub(crate) async fn service() -> Result<SandboxesProxy<'static>> {
    SandboxesProxy::new(bus().await?)
        .await
        .map_err(|e| Error::internal(format_args!("sandboxes: {e}")))
}

/// The service's codes that the page has a sentence for.
const CODES: &[&str] = &[
    "sandboxes-off",
    "sandboxes-on",
    "storage-missing",
    "settings-unreadable",
    "storage-unsafe",
    "setting-invalid",
    "name-invalid",
    "idle-limit",
    "keep-limit",
    "cpus-limit",
    "memory-limit",
    "disk-limit",
    "home-not-allowed",
    "not-found",
    "record-unreadable",
    "record-newer",
    "too-many",
    "storage-limit",
    "storage-short",
    "memory-short",
    "busy",
    "no-virtualization",
    "image-missing",
    "image-damaged",
    "network-changed",
    "start-failed",
    "not-running",
    "terminals-limit",
    "too-many-calls",
    "key-invalid",
    "key-weak",
    "too-many-keys",
];

/// The code and the text, when it was the service that refused.
pub(crate) fn refusal(e: &zbus::Error) -> Option<(&str, &str)> {
    match e {
        zbus::Error::MethodError(name, Some(message), _) if name.as_str().ends_with(".Refused") => {
            Some(message.split_once(": ").unwrap_or((message, "")))
        }
        _ => None,
    }
}

pub(crate) fn failure(e: zbus::Error) -> Error {
    if let Some((code, detail)) = refusal(&e) {
        return match CODES.iter().find(|c| **c == code) {
            Some(code) => {
                let status = match *code {
                    "not-found" => StatusCode::NOT_FOUND,
                    _ => StatusCode::CONFLICT,
                };
                Error::new(status, code, detail)
            }
            None => Error::internal(format_args!("sandboxes: {code}: {detail}")),
        };
    }
    match &e {
        zbus::Error::MethodError(name, ..)
            if matches!(
                name.as_str().rsplit('.').next(),
                Some("ServiceUnknown" | "NameHasNoOwner" | "NoReply" | "TimedOut" | "Timeout")
            ) =>
        {
            Error::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "sandboxes-unavailable",
                "The service for sandboxes isn't running.",
            )
        }
        _ => Error::internal(format_args!("sandboxes: {e}")),
    }
}

pub(crate) fn read<T: for<'a> Deserialize<'a>>(json: &str) -> Result<T> {
    serde_json::from_str(json).map_err(|e| Error::internal(format_args!("sandboxes: {e}")))
}

/// Who asks for a change, for the activity list.
struct Asker(String, String);

impl Asker {
    fn new(Admin(signed_in): Admin, Client(client): Client) -> Self {
        Self(signed_in.account.name, client)
    }

    async fn noted<T>(
        self,
        state: &AppState,
        action: &'static str,
        done: zbus::Result<T>,
    ) -> Result<T> {
        let outcome = if done.is_ok() { "success" } else { "refused" };
        audit(state, Some(self.0), action, self.1, outcome).await;
        done.map_err(failure)
    }
}

async fn overview(State(state): State<AppState>, _admin: Admin) -> Result<Json<SandboxesOverview>> {
    let mut all: SandboxesOverview = read(&service().await?.overview().await.map_err(failure)?)?;
    if all.sandboxes.iter().any(|s| s.owner.is_some()) {
        let names = state.store.run(|conn| crate::agents::names(conn)).await?;
        for s in &mut all.sandboxes {
            s.agent = s.owner.as_ref().and_then(|id| names.get(id).cloned());
        }
    }
    if all.sandboxes.iter().any(|s| !s.keys.is_empty()) {
        let accounts = state.store.run(|conn| store::accounts(conn)).await?;
        for key in all.sandboxes.iter_mut().flat_map(|s| &mut s.keys) {
            let account = accounts
                .iter()
                .find(|a| Some(&a.uid128) == key.account.as_ref());
            key.person = account.map(|a| a.name.clone());
        }
    }
    Ok(Json(all))
}

/// The SSH keys that an account added, as a person would name them.
pub(crate) async fn account_keys(account: &str) -> Result<Vec<String>> {
    if !AVAILABLE {
        return Ok(Vec::new());
    }
    let all: SandboxesOverview = read(&service().await?.overview().await.map_err(failure)?)?;
    let mut names = Vec::new();
    for s in all.sandboxes {
        for key in s.keys {
            if key.account.as_deref() == Some(account) {
                let name = [key.name, key.fingerprint]
                    .into_iter()
                    .find(|n| !n.is_empty());
                names.push(format!("{} ({})", name.unwrap_or_default(), s.name));
            }
        }
    }
    Ok(names)
}

/// Takes back the SSH keys that an account added and ends their connections.
pub(crate) async fn forget_account(account: &str) -> Result<()> {
    if !AVAILABLE {
        return Ok(());
    }
    let done = service().await?.forget_accounts(&[account]).await;
    done.map_err(failure)
}

async fn loads(_admin: Admin, UrlPath(id): UrlPath<String>) -> Result<Json<SandboxLoads>> {
    read(&service().await?.loads(&id).await.map_err(failure)?).map(Json)
}

async fn ports(_admin: Admin, UrlPath(id): UrlPath<String>) -> Result<Json<Vec<SandboxPort>>> {
    read(&service().await?.ports(&id).await.map_err(failure)?).map(Json)
}

async fn configure(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    Json(limits): Json<SandboxLimits>,
) -> Result<()> {
    let done = service().await?.configure(&json!(limits).to_string()).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-settings", done).await
}

async fn turn_off(State(state): State<AppState>, admin: Admin, client: Client) -> Result<()> {
    let done = service().await?.turn_off().await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandboxes-off", done).await
}

async fn stop_all(State(state): State<AppState>, admin: Admin, client: Client) -> Result<()> {
    let done = service().await?.stop_all().await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandboxes-stop", done).await
}

async fn delete_all(State(state): State<AppState>, admin: Admin, client: Client) -> Result<()> {
    let done = service().await?.delete_all().await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandboxes-delete", done).await
}

async fn fetch_image(_admin: Admin) -> Result<()> {
    service().await?.fetch_image().await.map_err(failure)
}

async fn create(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    Json(new): Json<SandboxCreate>,
) -> Result<Json<SandboxCreated>> {
    let mut wish = json!(new);
    // Made by a person: the limits for one agent don't apply.
    wish["owner"] = json!(null);
    let done = service().await?.create(&wish.to_string()).await;
    let asker = Asker::new(admin, client);
    let made = asker.noted(&state, "sandbox-create", done).await?;
    read(&made).map(Json)
}

async fn start(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    UrlPath(id): UrlPath<String>,
) -> Result<()> {
    let done = service().await?.start(&id).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-start", done).await
}

async fn stop(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    UrlPath(id): UrlPath<String>,
) -> Result<()> {
    let done = service().await?.stop(&id).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-stop", done).await
}

async fn delete(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    UrlPath(id): UrlPath<String>,
) -> Result<()> {
    let done = service().await?.delete(&id).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-delete", done).await
}

async fn change(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    UrlPath(id): UrlPath<String>,
    Json(new): Json<SandboxChange>,
) -> Result<()> {
    let service = service().await?;
    let overview: SandboxesOverview = read(&service.overview().await.map_err(failure)?)?;
    let now = overview.sandboxes.into_iter().find(|s| s.id == id);
    let done = apply(&service, now, &id, &new).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-change", done).await
}

/// Only what differs, so that a limit that was lowered since doesn't stand in
/// the way of something else.
async fn apply(
    service: &SandboxesProxy<'_>,
    now: Option<Sandbox>,
    id: &str,
    new: &SandboxChange,
) -> zbus::Result<()> {
    let now = now.as_ref();
    if now.is_none_or(|s| (s.idle_minutes, s.keep_days) != (new.idle_minutes, new.keep_days)) {
        let span = json!({ "idleMinutes": new.idle_minutes, "keepDays": new.keep_days });
        service.set_span(id, &span.to_string()).await?;
    }
    if now.is_none_or(|s| (s.cpus, s.memory_mib) != (new.cpus, new.memory_mib)) {
        let size = json!({ "cpus": new.cpus, "memoryMib": new.memory_mib });
        service.set_size(id, &size.to_string()).await?;
    }
    if now.is_none_or(|s| s.reach != new.reach) {
        let reach = json!(new.reach);
        service.set_reach(id, reach.as_str().unwrap_or("")).await?;
    }
    Ok(())
}

async fn ssh(
    State(state): State<AppState>,
    _admin: Admin,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<SandboxSsh>> {
    let all: SandboxesOverview = read(&service().await?.overview().await.map_err(failure)?)?;
    let found = all.sandboxes.iter().find(|s| s.id == id);
    let sandbox = found.ok_or_else(|| {
        Error::new(
            StatusCode::NOT_FOUND,
            "not-found",
            "There is no such sandbox.",
        )
    })?;
    let server = state.reach().0;
    Ok(Json(sandbox_ssh::instructions(
        &server, &all.ssh, sandbox, None,
    )))
}

async fn add_key(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    client: Client,
    UrlPath(id): UrlPath<String>,
    Json(new): Json<SandboxKeyAdd>,
) -> Result<()> {
    let service = service().await?;
    let done = service.add_key(&id, &new.key, &admin.account.uid128).await;
    let asker = Asker::new(Admin(admin), client);
    asker.noted(&state, "sandbox-key-add", done).await
}

async fn remove_key(
    State(state): State<AppState>,
    admin: Admin,
    client: Client,
    UrlPath(id): UrlPath<String>,
    Json(old): Json<SandboxKeyRemove>,
) -> Result<()> {
    let done = service().await?.remove_key(&id, &old.fingerprint).await;
    let asker = Asker::new(admin, client);
    asker.noted(&state, "sandbox-key-remove", done).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_refusals_reach_the_page() {
        let refused = |message: &str| {
            let name = "dev.enzim.Sandboxes1.Error.Refused".try_into().unwrap();
            let sent = zbus::message::Message::method_call("/", "A");
            let sent = sent.build(&()).unwrap();
            failure(zbus::Error::MethodError(name, Some(message.into()), sent)).code
        };
        assert_eq!(
            refused("memory-short: not enough free memory"),
            "memory-short"
        );
        assert_eq!(refused("command-failed: /var/lib/secret"), "internal");
    }
}
