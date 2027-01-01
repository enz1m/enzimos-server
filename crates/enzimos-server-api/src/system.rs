//! The API's view of the root service: queries, planned operations and share logins.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use axum::http::StatusCode;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::OnceCell;

use crate::error::{Error, Result};

pub type QueryFuture<'a> = Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>>;

/// Something `Debug` must not print.
#[derive(Clone, PartialEq)]
pub struct Private<T>(pub T);
impl<T> std::fmt::Debug for Private<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<private>")
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Ssh(Value),
    Mounts(MountRequest),
    AppBackup(Value),
    CloudBackup(CloudRequest),
    Hardware(CloudRequest),
    PublishSeed(String, SeedBytes),
    Replication {
        scope: String,
        identity: String,
        request: Value,
    },
    Automation {
        actor: String,
        session: String,
        request: Value,
    },
    Query {
        name: String,
        params: Value,
    },
    Plan {
        id: String,
        operation: String,
        params: Value,
        actor: String,
    },
    Submit {
        id: String,
        plan_sha256: String,
    },
    Status {
        id: String,
    },
    Cancel {
        id: String,
    },
    SetShareUser {
        name: String,
        password: String,
    },
    SetTimeZone {
        zone: String,
    },
    RefreshSmartShares {
        accounts: std::collections::BTreeMap<String, String>,
    },
    RevokeSmartAccount {
        uid: String,
    },
    RemoveShareUser {
        name: String,
    },
    BindTpm {
        recovery_key: Private<String>,
    },
    RecoveryKey {
        action: &'static str,
        params: Private<Value>,
    },
    UnlockDisks {
        target: String,
        passphrase: Private<zeroize::Zeroizing<String>>,
        writable: bool,
    },
    LockDisks {
        target: String,
    },
    FactoryReset {
        hostname: String,
        apply: bool,
    },
    TestUps,
    /// Forward credentials without putting them in an operation record.
    ConfigureUps {
        params: Value,
    },
    ExportConfig,
    NetworkConfirm {
        keep: bool,
        id: String,
    },
    SetHostname {
        name: String,
    },
    /// Adds a VPN peer; an empty key makes a key pair for it.
    VpnAddPeer {
        name: String,
        public_key: String,
        device: String,
    },
    VpnForgetDevice {
        device: String,
    },
    RestoreConfig {
        bundle: Value,
        code: String,
        approve: Vec<String>,
    },
    /// Ends setup for good on the root side.
    CloseSetup,
    BeginSetup,
    AbandonRestore {
        code: String,
    },
    RestoreFinish {
        id: String,
    },
    Files {
        account: String,
        action: String,
        params: Value,
    },
}

pub type OpenedFuture<'a> = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<(std::os::fd::OwnedFd, Value)>> + Send + 'a>,
>;

pub trait SystemClient: Send + Sync {
    fn call(&self, call: Call) -> QueryFuture<'_>;

    fn wait_status(&self, id: String) -> QueryFuture<'_> {
        self.call(Call::Status { id })
    }

    /// Changes whenever the root service starts again.
    fn started(&self) -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
        Box::pin(async { Some(String::new()) })
    }

    fn open_file<'a>(&'a self, account: &'a str, mode: &'a str, params: Value) -> OpenedFuture<'a> {
        let _ = (account, mode, params);
        Box::pin(async { Err(Error::internal("files are not available here")) })
    }

    fn query<'a>(&'a self, name: &'a str) -> QueryFuture<'a> {
        self.call(Call::Query {
            name: name.to_owned(),
            params: json!({}),
        })
    }
}

/// Refusal codes the root service uses, as static strings for [`Error`].
const CODES: &[&str] = &[
    "app-storage",
    "insufficient-space",
    "busy",
    "no-tpm",
    "not-encrypted",
    "authentication-failed",
    "recovery-key-refused",
    "recovery-key-needed",
    "recovery-key-expired",
    "recovery-key-mismatch",
    "recovery-key-incomplete",
    "old-key-kept",
    "new-key-kept",
    "already-imported",
    "already-set-up",
    "restore-storage-exists",
    "already-shared",
    "dataset-not-found",
    "change-incomplete",
    "disk-changed",
    "disk-in-use",
    "disk-no-identity",
    "disk-not-empty",
    "erase-failed",
    "erase-incomplete",
    "disk-not-found",
    "import-failed",
    "name-taken",
    "not-found",
    "not-importable",
    "plan-expired",
    "plan-stale",
    "pool-not-found",
    "read-only",
    "request-invalid",
    "unknown-operation",
    "user-not-found",
    "user-failed",
    "command-failed",
    "share-config-failed",
    "smart-record-invalid",
    "pool-newer",
    "zfs-not-loaded",
    "smart-folder-people",
    "smart-snapshot-in-use",
    "app-folder-closed",
    "app-folder-nobody",
    "app-folder-full",
    "folder-full",
    "storage-state-unavailable",
    "smart-provider-failed",
    "snapshot-failed",
    "release-failed",
    "unavailable",
    "plan-invalid",
    "plan-changed",
    "request-id-reused",
    "timezone-failed",
    "ups-failed",
    "ups-test-unsupported",
    "ups-test-failed",
    "ups-not-ready",
    "ups-unreachable",
    "ups-off",
    "reset-unavailable",
    "reset-failed",
    "reset-pending",
    "hostname-mismatch",
    "server-busy",
    "backup-invalid",
    "ownership-conflict",
    "pool-conflict",
    "restore-running",
    "restore-interrupted",
    "setup-running",
    "disk-busy",
    "disks-starting",
    "pool-in-use",
    "network-failed",
    "network-pending",
    "network-in-use",
    "network-state",
    "vpn-failed",
    "vpn-off",
    "vpn-revoked",
    "vpn-full",
    "catalogue-unavailable",
    "already-installed",
    "policy",
    "no-gpu",
    "port-taken",
    "up-to-date",
    "storage-added",
    "permissions-expanded",
    "app-runtime-failed",
    "app-unhealthy",
    "custom-app",
    "update-rolled-back",
    "update-rollback-failed",
    "docker-unavailable",
    "rollback-failed",
    "operation-cancelled",
    "operation-running",
    "operation-uncertain",
    "transition-refused",
    "update-unsupported",
    "check-first",
    "channel-invalid",
    "channel-expired",
    "channel-older",
    "channel-unreachable",
    "channel-signature",
    "update-unresolvable",
    "update-download-failed",
    "update-install-failed",
    "boot-update-failed",
    "restore-failed",
    "no-restore-point",
    "source-invalid",
    "key-invalid",
    "state-write-failed",
    "state-unreadable",
    "pool-unsupported",
    "passphrase-refused",
    "exists",
    "file-changed",
    "smart-unsupported",
    "disk-busy",
    "send-failed",
    "upload-failed",
    "locked",
    "array-incomplete",
    "replace-failed",
    "rebuild-failed",
    "pool-unavailable",
    "disk-read-failed",
    "pool-not-answering",
    "share-paused",
    "shares-checking",
    "mount-failed",
    "parity-sync-failed",
    "no-kvm",
    "pool-unsuitable",
    "no-iommu",
    "vm-not-found",
    "vm-running",
    "vm-state",
    "vm-template",
    "vm-has-clones",
    "vm-damaged",
    "pool-not-mounted",
    "disk-shrink",
    "disk-missing",
    "disk-unavailable",
    "device-not-found",
    "device-missing",
    "device-changed",
    "device-busy",
    "passthrough-refused",
    "iso-not-found",
    "iso-not-ready",
    "rom-not-found",
    "mac-taken",
    "interface-not-found",
    "interface-unsuitable",
    "share-not-found",
    "balloon-with-hugepages",
    "hugepages-unavailable",
    "no-change",
    "unchanged",
    "update-pending",
    "acs-unsupported",
    "backup-damaged",
    "backup-newer",
    "vm-create-failed",
    "vm-update-failed",
    "vm-start-failed",
    "vm-power-failed",
    "vm-delete-failed",
    "vm-snapshot-failed",
    "vm-rollback-failed",
    "vm-clone-failed",
    "vm-backup-failed",
    "vm-restore-failed",
    "vm-define-failed",
    "vm-network-failed",
    "vm-not-running",
    "vm-console-failed",
    "vm-firmware-failed",
    "dataset-reserved",
    "media-in-use",
    "vm-import-failed",
    "secure-boot-keys-missing",
    "boot-change-pending",
    "boot-partition-missing",
    "rollback-interrupted",
    "snapshot-incomplete",
    "guest-frozen",
    "rom-changed",
    "iso-changed",
    "passthrough-changed",
    "console-loss-unconfirmed",
    "graphics-not-reserved",
    "graphics-needs-uefi",
    "graphics-helper-missing",
    "usb-ambiguous",
    "host-unknown",
    "vm-scan-incomplete",
    "vm-state-unknown",
    "vm-root-untrusted",
    "import-key-needed",
    "import-refused-copies",
    "import-refused-encrypted",
    "import-refused-features",
    "import-refused-in-use",
    "import-refused-incomplete",
    "import-refused-layout",
    "import-refused-missing-disks",
    "import-refused-no-pool",
    "import-refused-older-disk",
    "import-refused-other-system",
    "import-refused-partitions",
    "import-refused-replacing",
    "folder-closed",
];

/// Turns the root service's `Refused` error (`code: detail`) into an API
/// error with the same code.
pub fn refusal(message: &str) -> Error {
    let (code, detail) = message.split_once(": ").unwrap_or(("refused", message));
    match CODES.iter().find(|c| **c == code) {
        Some(code) => {
            let status = match *code {
                "not-found" | "pool-not-found" | "dataset-not-found" | "disk-not-found"
                | "user-not-found" | "vm-not-found" => StatusCode::NOT_FOUND,
                "request-invalid" | "unknown-operation" => StatusCode::BAD_REQUEST,
                "unavailable" => StatusCode::SERVICE_UNAVAILABLE,
                _ => StatusCode::CONFLICT,
            };
            Error::new(status, code, detail)
        }
        None => {
            let named = code
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
            let text = if named { detail } else { message };
            Error::new(StatusCode::CONFLICT, "refused", text)
        }
    }
}

/// `dev.enzim.ServerSystem1` on the system bus, connected on first use.
#[derive(Default)]
pub struct BusSystem {
    connection: OnceCell<zbus::Connection>,
    lending: OnceCell<()>,
}

impl BusSystem {
    async fn connection(&self) -> Result<&zbus::Connection, Error> {
        self.connection
            .get_or_try_init(zbus::Connection::system)
            .await
            .map_err(|e| Error::internal(format_args!("system bus: {e}")))
    }

    /// The system service, once it is there. The bus would keep a call until
    /// the service has started, and then run it long after the person gave up.
    async fn service(&self) -> Result<enzimos_server_system::ServerSystemProxy<'_>, Error> {
        let connection = self.connection().await?;
        let end = tokio::time::Instant::now() + START_WAIT;
        while self.started().await.is_none() {
            if tokio::time::Instant::now() >= end {
                return Err(starting());
            }
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
        enzimos_server_system::ServerSystemProxy::new(connection)
            .await
            .map_err(|e| Error::internal(format_args!("system service: {e}")))
    }
}

async fn lend(proxy: &enzimos_server_system::ServerSystemProxy<'_>) -> Result<()> {
    let mut closing = proxy.receive_closing().await.map_err(bus_error)?;
    tokio::spawn(async move {
        while let Some(signal) = closing.next().await {
            if let Ok(folder) = signal.args() {
                crate::files::lent::closing(&folder.path);
            }
        }
    });
    Ok(())
}

/// How long a call waits for a system service that isn't there, such as during its restart.
const START_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn starting() -> Error {
    Error::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "starting",
        "Your pools are still being opened. Try again in a moment.",
    )
}

fn bus_error(e: zbus::Error) -> Error {
    match &e {
        zbus::Error::MethodError(name, Some(message), _) if name.as_str().ends_with(".Refused") => {
            refusal(message)
        }
        zbus::Error::MethodError(name, ..)
            if matches!(
                name.as_str().rsplit('.').next(),
                Some("ServiceUnknown" | "NameHasNoOwner" | "NoReply" | "TimedOut" | "Timeout")
            ) =>
        {
            starting()
        }
        _ => Error::internal(format_args!("system service: {e}")),
    }
}

impl SystemClient for BusSystem {
    fn wait_status(&self, id: String) -> QueryFuture<'_> {
        Box::pin(async move {
            let proxy = self.service().await?;
            // Subscribe before reading so a terminal transition cannot fall
            // between the status check and the wait. Signals are only hints.
            let mut changes = proxy.receive_changed().await.map_err(bus_error)?;
            let current = self.call(Call::Status { id: id.clone() }).await?;
            if !matches!(
                current["state"].as_str(),
                Some("queued" | "running" | "planned")
            ) {
                return Ok(current);
            }
            let _ = tokio::time::timeout(std::time::Duration::from_secs(1), async {
                while let Some(signal) = changes.next().await {
                    if signal.args().is_ok_and(|args| args.request_id == id) {
                        break;
                    }
                }
            })
            .await;
            self.call(Call::Status { id }).await
        })
    }

    fn started(&self) -> Pin<Box<dyn Future<Output = Option<String>> + Send + '_>> {
        Box::pin(async move {
            let connection = self.connection().await.ok()?;
            let bus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
            let name =
                <enzimos_server_system::ServerSystemProxy as zbus::proxy::Defaults>::DESTINATION
                    .clone()?;
            Some(bus.get_name_owner(name).await.ok()?.to_string())
        })
    }

    fn call(&self, call: Call) -> QueryFuture<'_> {
        Box::pin(async move {
            let proxy = self.service().await?;
            let answer = match call {
                Call::Ssh(request) => proxy.ssh(&request.to_string()).await,
                Call::Mounts(request) => proxy.mounts(&request.0.to_string()).await,
                Call::CloudBackup(request) => proxy.cloud_backup(&request.0.to_string()).await,
                Call::PublishSeed(name, bytes) => proxy.publish_seed(&name, &bytes.0).await,
                Call::Hardware(request) => proxy.hardware(&request.0.to_string()).await,
                Call::AppBackup(request) => proxy.app_backup(&request.to_string()).await,
                Call::Replication {
                    scope,
                    identity,
                    request,
                } => {
                    proxy
                        .replication(&scope, &identity, &request.to_string())
                        .await
                }
                Call::Automation {
                    actor,
                    session,
                    request,
                } => {
                    proxy
                        .automation(&actor, &session, &request.to_string())
                        .await
                }
                Call::Query { name, params } => proxy.query(&name, &params.to_string()).await,
                Call::Plan {
                    id,
                    operation,
                    params,
                    actor,
                } => {
                    proxy
                        .plan(&id, &operation, &params.to_string(), &actor)
                        .await
                }
                Call::Submit { id, plan_sha256 } => proxy.submit(&id, &plan_sha256).await,
                Call::Status { id } => proxy.status(&id).await,
                Call::Cancel { id } => proxy.cancel(&id).await,
                Call::SetShareUser { name, password } => proxy
                    .set_share_user(&name, &password)
                    .await
                    .map(|()| "null".to_owned()),
                Call::RefreshSmartShares { accounts } => proxy
                    .refresh_smart_shares(
                        &serde_json::to_string(&accounts).map_err(Error::internal)?,
                    )
                    .await
                    .map(|()| "null".to_owned()),
                Call::RevokeSmartAccount { uid } => proxy
                    .revoke_smart_account(&uid)
                    .await
                    .map(|()| "null".to_owned()),
                Call::RemoveShareUser { name } => proxy
                    .remove_share_user(&name)
                    .await
                    .map(|()| "null".to_owned()),
                Call::SetTimeZone { zone } => {
                    proxy.set_time_zone(&zone).await.map(|()| "null".to_owned())
                }
                Call::BindTpm { recovery_key } => proxy
                    .bind_tpm(&recovery_key.0)
                    .await
                    .map(|()| "null".to_owned()),
                Call::RecoveryKey { action, params } => {
                    proxy.recovery_key(action, &params.0.to_string()).await
                }
                Call::UnlockDisks {
                    target,
                    passphrase,
                    writable,
                } => proxy.unlock_disks(&target, &passphrase.0, writable).await,
                Call::LockDisks { target } => {
                    proxy.lock_disks(&target).await.map(|()| "null".to_owned())
                }
                Call::Files {
                    account,
                    action,
                    params,
                } => proxy.files(&account, &action, &params.to_string()).await,
                Call::FactoryReset { hostname, apply } => {
                    proxy.factory_reset(&hostname, apply).await
                }
                Call::TestUps => proxy.test_ups().await,
                Call::ConfigureUps { params } => proxy.configure_ups(&params.to_string()).await,
                Call::ExportConfig => proxy.export_config().await,
                Call::RestoreConfig {
                    bundle,
                    code,
                    approve,
                } => {
                    let approve: Vec<&str> = approve.iter().map(String::as_str).collect();
                    proxy
                        .restore_config(&bundle.to_string(), &code, &approve)
                        .await
                }
                Call::RestoreFinish { id } => proxy.restore_finish(&id).await,
                Call::CloseSetup => proxy.close_setup().await.map(|()| "null".to_owned()),
                Call::BeginSetup => proxy.begin_setup().await.map(|()| "null".to_owned()),
                Call::AbandonRestore { code } => proxy
                    .abandon_restore(&code)
                    .await
                    .map(|()| "null".to_owned()),
                Call::NetworkConfirm { keep, id } => proxy.network_confirm(keep, &id).await,
                Call::VpnAddPeer {
                    name,
                    public_key,
                    device,
                } => proxy.vpn_add_peer(&name, &public_key, &device).await,
                Call::VpnForgetDevice { device } => proxy.vpn_forget_device(&device).await,
                Call::SetHostname { name } => {
                    proxy.set_hostname(&name).await.map(|()| "null".to_owned())
                }
            }
            .map_err(bus_error)?;
            serde_json::from_str(&answer).map_err(Error::internal)
        })
    }

    fn open_file<'a>(&'a self, account: &'a str, mode: &'a str, params: Value) -> OpenedFuture<'a> {
        Box::pin(async move {
            let proxy = self.service().await?;
            self.lending.get_or_try_init(|| lend(&proxy)).await?;
            let (fd, details) = proxy
                .open_file(account, mode, &params.to_string())
                .await
                .map_err(bus_error)?;
            let details = serde_json::from_str(&details).map_err(Error::internal)?;
            Ok((std::os::fd::OwnedFd::from(fd), details))
        })
    }
}

/// Fixed answers, for tests and for running the API without the root
/// service. Queries answer by name; other calls answer by their kind
/// (`plan`, `submit`, `status`, `share-user`) and are recorded.
#[derive(Default)]
pub struct FixedSystem {
    pub answers: Mutex<std::collections::HashMap<String, Value>>,
    pub calls: Mutex<Vec<Call>>,
}

impl FixedSystem {
    pub fn with(self, name: &str, answer: Value) -> Arc<Self> {
        self.set(name, answer);
        Arc::new(self)
    }

    pub fn set(&self, name: &str, answer: Value) {
        self.answers
            .lock()
            .expect("fixture lock")
            .insert(name.to_owned(), answer);
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().expect("fixture lock").clone()
    }
}

impl SystemClient for FixedSystem {
    fn call(&self, call: Call) -> QueryFuture<'_> {
        let key = match &call {
            Call::Ssh(_) => "ssh".into(),
            Call::Mounts(_) => "mounts".into(),
            Call::CloudBackup(_) => "cloud-backup".into(),
            Call::PublishSeed(..) => "publish-seed".into(),
            Call::Hardware(_) => "hardware".into(),
            Call::AppBackup(_) => "app-backup".into(),
            Call::Replication { .. } => "replication".into(),
            Call::Automation { .. } => "automation".into(),
            Call::Query { name, .. } => name.clone(),
            Call::Plan { .. } => "plan".into(),
            Call::Submit { .. } => "submit".into(),
            Call::Status { .. } => "status".into(),
            Call::Cancel { .. } => "cancel".into(),
            Call::RefreshSmartShares { .. } => "smart-refresh".into(),
            Call::RevokeSmartAccount { .. } => "smart-revoke".into(),
            Call::SetShareUser { .. } | Call::RemoveShareUser { .. } => "share-user".into(),
            Call::SetTimeZone { .. } => "set-time-zone".into(),
            Call::BindTpm { .. } => "bind-tpm".into(),
            Call::RecoveryKey { .. } => "recovery-key".into(),
            Call::UnlockDisks { .. } => "unlock-disks".into(),
            Call::LockDisks { .. } => "lock-disks".into(),
            Call::Files { action, .. } => format!("files-{action}"),
            Call::FactoryReset { .. } => "factory-reset".into(),
            Call::TestUps => "test-ups".into(),
            Call::ConfigureUps { .. } => "configure-ups".into(),
            Call::ExportConfig => "export-config".into(),
            Call::SetHostname { .. } => "set-hostname".into(),
            Call::VpnAddPeer { .. } => "vpn-add-peer".into(),
            Call::VpnForgetDevice { .. } => "vpn-forget-device".into(),
            Call::NetworkConfirm { keep, .. } => if *keep {
                "network-keep"
            } else {
                "network-undo"
            }
            .into(),
            Call::RestoreConfig { .. } => "restore-config".into(),
            Call::RestoreFinish { .. } => "restore-finish".into(),
            Call::CloseSetup => "close-setup".into(),
            Call::BeginSetup => "begin-setup".into(),
            Call::AbandonRestore { .. } => "abandon-restore".into(),
        };
        self.calls.lock().expect("fixture lock").push(call);
        let answer = self
            .answers
            .lock()
            .expect("fixture lock")
            .get(&key)
            .cloned();
        Box::pin(async move {
            match answer {
                Some(Value::String(refused)) if refused.starts_with("refused:") => {
                    Err(refusal(refused.trim_start_matches("refused:")))
                }
                Some(answer) => Ok(answer),
                // Share logins succeed unless a test says otherwise.
                None if key == "replication"
                    || key == "smart-refresh"
                    || key == "smart-revoke"
                    || key == "share-user"
                    || key == "set-time-zone"
                    || key == "bind-tpm"
                    || key == "lock-disks"
                    || key == "close-setup"
                    || key == "begin-setup" =>
                {
                    Ok(Value::Null)
                }
                None => Err(Error::internal(format_args!("no fixture for {key}"))),
            }
        })
    }
}

#[derive(Clone, PartialEq)]
pub struct MountRequest(pub Value);
impl std::fmt::Debug for MountRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private mount request]")
    }
}

#[derive(Clone, PartialEq)]
pub struct CloudRequest(pub(crate) Value);
impl std::fmt::Debug for CloudRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private cloud backup request]")
    }
}

#[derive(Clone, PartialEq)]
pub struct SeedBytes(pub(crate) Vec<u8>);
impl std::fmt::Debug for SeedBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<private seed>")
    }
}
