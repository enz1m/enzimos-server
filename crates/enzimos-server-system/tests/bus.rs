//! The service on a private D-Bus daemon: caller checks, the plan/submit
//! lifecycle, failures and change signals.

use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use enzimos_server_system::provider::{ProgressFn, RunFuture};
use enzimos_server_system::{OBJECT_PATH, Provider, Registry, ServerSystemProxy, Service, Store};
use enzimos_server_system::{Queries, Query};
use futures_util::StreamExt;
use serde_json::{Value, json};

struct Bus {
    daemon: Child,
    address: String,
    _dir: tempfile::TempDir,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn private_bus() -> Bus {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("bus");
    let config = dir.path().join("bus.conf");
    std::fs::write(
        &config,
        format!(
            r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#,
            socket.display()
        ),
    )
    .unwrap();
    let daemon = Command::new("dbus-daemon")
        .arg("--nofork")
        .arg(format!("--config-file={}", config.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon is installed");
    for _ in 0..100 {
        if Path::new(&socket).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Bus {
        daemon,
        address: format!("unix:path={}", socket.display()),
        _dir: dir,
    }
}

/// Doubles `n`; fails for negative numbers.
struct Double;

impl Provider for Double {
    fn name(&self) -> &'static str {
        "double"
    }

    fn plan(&self, params: &Value) -> Result<Value, enzimos_server_system::operation::Refusal> {
        let n = params["n"]
            .as_i64()
            .ok_or(enzimos_server_system::operation::Refusal(
                "request-invalid",
                "n".into(),
            ))?;
        Ok(json!({ "n": n }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        Box::pin(async move {
            progress("doubling");
            let n = plan["n"].as_i64().unwrap();
            if n < 0 {
                return Err(enzimos_server_system::operation::Refusal(
                    "negative",
                    "cannot double".into(),
                ));
            }
            Ok(json!({ "doubled": n * 2 }))
        })
    }
}

struct Snapshot;

impl Provider for Snapshot {
    fn name(&self) -> &'static str {
        "snapshot-create"
    }

    fn plan(&self, _: &Value) -> Result<Value, enzimos_server_system::operation::Refusal> {
        Ok(json!({}))
    }

    fn run(&self, _: Value, _: ProgressFn) -> RunFuture {
        Box::pin(async { Ok(Value::Null) })
    }
}

struct Echo;

impl Query for Echo {
    fn name(&self) -> &'static str {
        "echo"
    }

    fn run(&self, params: &Value) -> Result<Value, enzimos_server_system::operation::Refusal> {
        Ok(params.clone())
    }
}

const ID: &str = "00112233445566778899aabbccddeeff";

async fn start(bus: &Bus, allowed: Vec<u32>, state: &Path) -> zbus::Connection {
    let store = Store::open(state, 0).unwrap();
    let (service, worker) = Service::with_clock(
        store,
        Registry::default().with(Double).with(Snapshot).with(Update),
        allowed,
        Arc::new(|| 1_000),
    );
    let service = service.with_queries(Queries::default().with(Echo));
    let connection = zbus::connection::Builder::address(bus.address.as_str())
        .serve_at(OBJECT_PATH, service)
        .name("dev.enzim.ServerSystem1")
        .build()
        .await
        .unwrap();
    tokio::spawn(worker.run(connection.clone()));
    connection
}

async fn client(bus: &Bus) -> ServerSystemProxy<'static> {
    let connection = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .unwrap();
    ServerSystemProxy::new(&connection).await.unwrap()
}

fn uid() -> u32 {
    nix::unistd::getuid().as_raw()
}

fn parse(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

async fn wait_for(proxy: &ServerSystemProxy<'_>, id: &str, state: &str) -> Value {
    for _ in 0..200 {
        let record = parse(&proxy.status(id).await.unwrap());
        if record["state"] == state {
            return record;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{id} never reached {state}");
}

#[tokio::test]
async fn refuses_callers_that_are_not_allowed() {
    if uid() == 0 {
        return; // root is always allowed
    }
    let bus = private_bus();
    let state = tempfile::tempdir().unwrap();
    let _service = start(&bus, vec![uid() + 1], state.path()).await;
    let proxy = client(&bus).await;
    let error = proxy.get_capabilities().await.unwrap_err().to_string();
    assert!(error.contains("AccessDenied"), "{error}");
    let error = proxy
        .plan(ID, "double", r#"{"n":2}"#, "anna")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("AccessDenied"), "{error}");
}

#[tokio::test]
async fn plans_submits_and_completes_with_signals() {
    let bus = private_bus();
    let state = tempfile::tempdir().unwrap();
    let _service = start(&bus, vec![uid()], state.path()).await;
    let proxy = client(&bus).await;
    let caps = parse(&proxy.get_capabilities().await.unwrap());
    assert_eq!(
        caps["operations"],
        json!(["double", "snapshot-create", "system-update"])
    );

    let mut changes = proxy.receive_changed().await.unwrap();
    let planned = parse(
        &proxy
            .plan(ID, "double", r#"{"n":21}"#, "anna")
            .await
            .unwrap(),
    );
    assert_eq!(
        (planned["state"].as_str(), &planned["plan"]),
        (Some("planned"), &json!({"n": 21}))
    );
    let error = proxy
        .submit(ID, &"0".repeat(64))
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("plan-changed"), "{error}");

    let digest = planned["planSha256"].as_str().unwrap();
    proxy.submit(ID, digest).await.unwrap();
    let done = wait_for(&proxy, ID, "completed").await;
    assert_eq!(done["result"], json!({"doubled": 42}));
    assert_eq!(done["actor"], "anna");

    let mut seen = Vec::new();
    while seen.last().map(String::as_str) != Some("completed") {
        let signal = tokio::time::timeout(Duration::from_secs(5), changes.next())
            .await
            .unwrap()
            .unwrap();
        seen.push(signal.args().unwrap().state);
    }
    assert_eq!(seen, ["queued", "running", "completed"]);

    assert_eq!(
        parse(&proxy.submit(ID, digest).await.unwrap())["state"],
        "completed"
    );
}

#[tokio::test]
async fn a_snapshot_does_not_wait_for_an_app_backup_and_other_changes_say_they_do() {
    let bus = private_bus();
    let state = tempfile::tempdir().unwrap();
    let _service = start(&bus, vec![uid()], state.path()).await;
    let proxy = client(&bus).await;
    let submit = async |id: &str, operation: &str| {
        let planned = proxy.plan(id, operation, r#"{"n":1}"#, "anna").await;
        let digest = parse(&planned.unwrap())["planSha256"].clone();
        proxy.submit(id, digest.as_str().unwrap()).await.unwrap();
    };
    let backup = enzimos_server_system::apps::backup::CHANGE.lock().await;
    submit(ID, "snapshot-create").await;
    wait_for(&proxy, ID, "completed").await;

    let other = ID.replace('0', "1");
    submit(&other, "double").await;
    let mut record = wait_for(&proxy, &other, "running").await;
    for _ in 0..200 {
        if record["progress"] == "planned" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        record = parse(&proxy.status(&other).await.unwrap());
    }
    assert_eq!(record["progress"], "planned");
    drop(backup);
    wait_for(&proxy, &other, "completed").await;
}

#[tokio::test]
async fn an_operation_interrupted_by_a_restart_is_not_replayed() {
    let bus = private_bus();
    let state = tempfile::tempdir().unwrap();
    {
        let mut store = Store::open(state.path(), 0).unwrap();
        let planned = store
            .plan(ID, "double", "anna", json!({"n": 1}), 0)
            .unwrap();
        store.submit(ID, &planned.plan_sha256, 0).unwrap();
        store.start(ID, 0).unwrap();
    }
    let _service = start(&bus, vec![uid()], state.path()).await;
    let proxy = client(&bus).await;
    let record = parse(&proxy.status(ID).await.unwrap());
    assert_eq!(
        (record["state"].as_str(), record["error"].as_str()),
        (Some("uncertain"), Some("interrupted"))
    );
    let error = proxy
        .submit(ID, record["planSha256"].as_str().unwrap())
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("operation-uncertain"), "{error}");
}

struct WritersActiveAwareFolderOp {
    writable_on_plan: std::sync::Arc<std::sync::atomic::AtomicBool>,
    writable_on_run: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Provider for WritersActiveAwareFolderOp {
    fn name(&self) -> &'static str {
        "smart-folder-create"
    }

    fn plan(&self, params: &Value) -> Result<Value, enzimos_server_system::operation::Refusal> {
        if self
            .writable_on_plan
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(enzimos_server_system::operation::Refusal(
                "smart-record-invalid",
                enzimos_server_system::storage::smart_pools::backend::WRITERS_ACTIVE_REFUSAL.into(),
            ));
        }
        Ok(json!({ "params": params, "operation": "smart-folder-create" }))
    }

    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture {
        let writable = self.writable_on_run.clone();
        Box::pin(async move {
            progress("checking-smart-pool");
            if writable.load(std::sync::atomic::Ordering::Acquire) {
                return Err(enzimos_server_system::operation::Refusal(
                    "smart-record-invalid",
                    enzimos_server_system::storage::smart_pools::backend::WRITERS_ACTIVE_REFUSAL
                        .into(),
                ));
            }
            Ok(json!({ "pool": plan["params"]["pool"], "folder": plan["params"]["name"] }))
        })
    }
}

#[tokio::test]
async fn smart_folder_plan_and_perform_through_worker_refuses_writable_storage_without_deadlock() {
    let bus = private_bus();
    let dir = tempfile::tempdir().unwrap();
    let writable_on_plan = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let writable_on_run = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let store = Store::open(dir.path(), 0).unwrap();
    let (service, worker) = Service::with_clock(
        store,
        Registry::default()
            .with(Double)
            .with(WritersActiveAwareFolderOp {
                writable_on_plan: writable_on_plan.clone(),
                writable_on_run: writable_on_run.clone(),
            }),
        vec![uid()],
        Arc::new(|| 1_000),
    );
    let connection = zbus::connection::Builder::address(bus.address.as_str())
        .serve_at(OBJECT_PATH, service)
        .name("dev.enzim.ServerSystem1")
        .build()
        .await
        .unwrap();
    tokio::spawn(worker.run(connection.clone()));
    let proxy = client(&bus).await;

    let err = proxy
        .plan(
            "11111111111111111111111111111111",
            "smart-folder-create",
            r#"{"pool":"p1","name":"photos"}"#,
            "admin",
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("App or VM storage is currently writable"),
        "unexpected error: {err}"
    );
    assert!(!err.contains("maintenance deferred while editors are active"));

    writable_on_plan.store(false, std::sync::atomic::Ordering::Release);
    writable_on_run.store(true, std::sync::atomic::Ordering::Release);
    let planned = parse(
        &proxy
            .plan(
                "22222222222222222222222222222222",
                "smart-folder-create",
                r#"{"pool":"p1","name":"photos"}"#,
                "admin",
            )
            .await
            .unwrap(),
    );
    proxy
        .submit(
            "22222222222222222222222222222222",
            planned["planSha256"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let failed = wait_for(&proxy, "22222222222222222222222222222222", "failed").await;
    assert_eq!(failed["error"], "smart-record-invalid");
    assert!(
        failed
            .to_string()
            .contains("App or VM storage is currently writable"),
        "unexpected failed record: {failed}"
    );

    writable_on_run.store(false, std::sync::atomic::Ordering::Release);
    let ok_plan = parse(
        &proxy
            .plan(
                "33333333333333333333333333333333",
                "smart-folder-create",
                r#"{"pool":"p1","name":"photos"}"#,
                "admin",
            )
            .await
            .unwrap(),
    );
    proxy
        .submit(
            "33333333333333333333333333333333",
            ok_plan["planSha256"].as_str().unwrap(),
        )
        .await
        .unwrap();
    let done = wait_for(&proxy, "33333333333333333333333333333333", "completed").await;
    assert_eq!(done["result"]["folder"], "photos");
}

struct Update;

impl Provider for Update {
    fn name(&self) -> &'static str {
        "system-update"
    }

    fn plan(&self, params: &Value) -> Result<Value, enzimos_server_system::operation::Refusal> {
        Ok(params.clone())
    }

    fn run(&self, _: Value, _: ProgressFn) -> RunFuture {
        unreachable!()
    }
}

#[tokio::test]
async fn reviewing_an_update_leaves_no_manual_plan_for_the_scheduler() {
    let bus = private_bus();
    let dir = tempfile::tempdir().unwrap();
    let _connection = start(&bus, vec![uid()], dir.path()).await;
    let proxy = client(&bus).await;
    let preview = parse(
        &proxy
            .plan(
                ID,
                "system-update",
                r#"{"sequence":2,"preview":true}"#,
                "anna",
            )
            .await
            .unwrap(),
    );
    assert_eq!(preview["plan"], json!({"sequence":2}));
    assert!(proxy.status(ID).await.is_err());
    let changed = parse(
        &proxy
            .plan(
                ID,
                "system-update",
                &json!({"sequence":3,"reviewed":preview["planSha256"]}).to_string(),
                "anna",
            )
            .await
            .unwrap(),
    );
    assert_eq!(changed["plan"], json!({"sequence":3}));
    assert!(proxy.status(ID).await.is_err());
    let saved = parse(
        &proxy
            .plan(ID, "system-update", r#"{"sequence":2}"#, "anna")
            .await
            .unwrap(),
    );
    assert_eq!(saved["planSha256"], preview["planSha256"]);
    assert!(proxy.status(ID).await.is_ok());
    assert!(
        proxy
            .submit(ID, changed["planSha256"].as_str().unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        parse(&proxy.status(ID).await.unwrap())["state"],
        "cancelled"
    );
}
