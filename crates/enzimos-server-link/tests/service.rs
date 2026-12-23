//! The `dev.enzim.ServerLink1` service in its own process on a private
//! session bus, pairing with a real server, with a stand-in for Files.

#[path = "../../enzimos-server-client/tests/common/mod.rs"]
mod common;

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::Server;
use serde_json::Value;

/// Records what Server Link asks of Files.
#[derive(Clone, Default)]
struct Mount {
    calls: Arc<Mutex<Vec<String>>>,
}

#[zbus::interface(name = "dev.enzim.Mount1")]
impl Mount {
    fn add_location(
        &self,
        uri: String,
        label: String,
        options: std::collections::HashMap<String, zbus::OwnedVariant>,
    ) -> String {
        let group: String = options
            .get("group")
            .and_then(|v| v.downcast_ref::<String>().ok())
            .unwrap_or_default();
        self.calls
            .lock()
            .unwrap()
            .push(format!("add {uri} {label} {group}"));
        format!("loc-{}", uri.rsplit('/').next().unwrap_or_default())
    }

    fn set_password(&self, id: String, user: String, _domain: String, secret: zbus::OwnedFd) {
        use std::io::Read;
        let mut file = std::fs::File::from(std::os::fd::OwnedFd::from(secret));
        let mut password = String::new();
        file.read_to_string(&mut password).unwrap();
        self.calls
            .lock()
            .unwrap()
            .push(format!("password {id} {user} {password}"));
    }

    fn remove_location(&self, id: String) {
        self.calls.lock().unwrap().push(format!("remove {id}"));
    }
}

struct Bus {
    daemon: std::process::Child,
    address: String,
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

fn private_bus(dir: &Path) -> Bus {
    let socket = dir.join("bus");
    let config = dir.join("bus.conf");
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
    let daemon = std::process::Command::new("dbus-daemon")
        .arg("--nofork")
        .arg(format!("--config-file={}", config.display()))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("dbus-daemon is installed");
    for _ in 0..200 {
        if socket.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Bus {
        daemon,
        address: format!("unix:path={}", socket.display()),
    }
}

async fn call(
    bus: &zbus::Connection,
    method: &str,
    body: &(impl serde::Serialize + zbus::zvariant::DynamicType),
) -> zbus::Result<zbus::Message> {
    tokio::time::timeout(
        Duration::from_secs(30),
        bus.call_method(
            Some("dev.enzim.ServerLink1"),
            "/dev/enzim/ServerLink1",
            Some("dev.enzim.ServerLink1"),
            method,
            body,
        ),
    )
    .await
    .unwrap_or_else(|_| panic!("{method} did not answer"))
}

async fn wait_for<F: Fn() -> bool>(what: &str, check: F) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pairs_over_dbus_and_sets_up_files_and_ai() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let bus = private_bus(dir.path());
    let connection = zbus::connection::Builder::address(bus.address.as_str())
        .build()
        .await
        .unwrap();
    let mount = Mount::default();
    connection
        .object_server()
        .at("/dev/enzim/Mount1", mount.clone())
        .await
        .unwrap();
    connection.request_name("dev.enzim.Mount1").await.unwrap();

    for sub in ["run", "config", "state"] {
        std::fs::create_dir_all(dir.path().join(sub)).unwrap();
    }
    let store = dir.path().join("pairings.json");
    // Another version of the desktop, to check it against this server.
    let binary = std::env::var_os("ENZIMOS_SERVER_LINK_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_enzimos-server-link").into());
    let mut service = tokio::process::Command::new(binary)
        .arg("service")
        .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
        .env("ENZIMOS_SERVER_LINK_STORE", &store)
        .env("XDG_RUNTIME_DIR", dir.path().join("run"))
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .env("XDG_STATE_HOME", dir.path().join("state"))
        .env("HOME", dir.path())
        .stderr(std::fs::File::create(dir.path().join("service.log")).unwrap())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let dbus = zbus::fdo::DBusProxy::new(&connection).await.unwrap();
    let log = dir.path().join("service.log");
    let _show_log = ShowLog(log.clone());
    for _ in 0..200 {
        if dbus
            .name_has_owner("dev.enzim.ServerLink1".try_into().unwrap())
            .await
            .unwrap()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let address = format!("localhost:{}", server.addr.port());
    let password = enzimos_server_link::integrations::sealed(b"correct horse battery").unwrap();

    // A wrong code is refused with its own error.
    let reply: String = call(
        &connection,
        "StartPairing",
        &(
            address.as_str(),
            "anna",
            zbus::Fd::from(&password),
            "",
            "anna-laptop",
        ),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    let started: Value = serde_json::from_str(&reply).unwrap();
    let (_, code) = server.pending_code().await;
    let wrong = if code.replace(' ', "") == "123456" {
        "654321"
    } else {
        "123456"
    };
    let refused = call(
        &connection,
        "FinishPairing",
        &(started["pairingId"].as_str().unwrap(), wrong, vec!["files"]),
    )
    .await;
    match refused {
        Err(zbus::Error::MethodError(name, _, _)) => {
            assert_eq!(name.as_str(), "dev.enzim.ServerLink1.Error.CodeMismatch")
        }
        other => panic!("{other:?}"),
    }

    // The right code pairs.
    let reply: String = call(
        &connection,
        "StartPairing",
        &(
            address.as_str(),
            "anna",
            zbus::Fd::from(&password),
            "",
            "anna-laptop",
        ),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    let started: Value = serde_json::from_str(&reply).unwrap();
    let (_, code) = server.pending_code().await;
    let id: String = call(
        &connection,
        "FinishPairing",
        &(
            started["pairingId"].as_str().unwrap(),
            code.as_str(),
            vec!["files", "ai"],
        ),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap();

    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&store).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let tls = dir.path().join("run/enzimos-server-link").join(&id);
    assert_eq!(
        std::fs::metadata(tls.join("device.pem"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    let provider: Value = serde_json::from_slice(
        &std::fs::read(
            dir.path()
                .join(format!("config/enzimos/ai-providers.d/server-{id}.json")),
        )
        .unwrap(),
    )
    .unwrap();
    let entry = &provider["providers"][format!("server-{id}")];
    assert_eq!(entry["kind"], "enzimos-server");
    assert_eq!(
        entry["identity_file"],
        tls.join("device.pem").to_str().unwrap()
    );

    let calls = mount.calls.clone();
    wait_for("shares in Files", || {
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.starts_with("password"))
            .count()
            >= 2
    })
    .await;
    let recorded = mount.calls.lock().unwrap().clone();
    assert!(
        recorded.contains(&format!(
            "add smb://anna@localhost/photos photos on {0} {0}",
            whoami()
        )),
        "{recorded:?}"
    );
    let password_call = recorded
        .iter()
        .find(|c| c.starts_with("password loc-photos anna "))
        .unwrap();
    assert_eq!(password_call.split(' ').nth(3).unwrap().len(), 29);

    // The list shows the server online once the event stream is up.
    let mut online = false;
    for _ in 0..100 {
        let list: String = call(&connection, "List", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        let list: Value = serde_json::from_str(&list).unwrap();
        if list[0]["online"] == true {
            assert_eq!(list[0]["account"], "anna");
            online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(online);

    // Pairing the same server again replaces the pairing and reconnects.
    let reply: String = call(
        &connection,
        "StartPairing",
        &(
            address.as_str(),
            "anna",
            zbus::Fd::from(&password),
            "",
            "anna-laptop",
        ),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    let started: Value = serde_json::from_str(&reply).unwrap();
    let (_, code) = server.pending_code().await;
    let again: String = call(
        &connection,
        "FinishPairing",
        &(
            started["pairingId"].as_str().unwrap(),
            code.as_str(),
            vec!["files", "ai"],
        ),
    )
    .await
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    assert_eq!(again, id);
    let mut online = false;
    for _ in 0..100 {
        let list: String = call(&connection, "List", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        let list: Value = serde_json::from_str(&list).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        if list[0]["online"] == true {
            online = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(online, "the new pairing connects");

    // Forgetting removes this computer from the server and undoes everything.
    call(&connection, "ForgetServer", &(id.as_str(),))
        .await
        .unwrap();
    // The device of the replaced pairing stays until an administrator removes
    // it; the one Server Link knew is gone.
    assert_eq!(server.devices().await.devices.len(), 1);
    assert!(
        !dir.path()
            .join(format!("config/enzimos/ai-providers.d/server-{id}.json"))
            .exists()
    );
    assert!(!tls.exists());
    let recorded = mount.calls.lock().unwrap().clone();
    assert!(
        recorded.contains(&"remove loc-photos".to_owned()),
        "{recorded:?}"
    );
    let list: String = call(&connection, "List", &())
        .await
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(list, "[]");
    let _ = service.kill().await;
}

/// Prints the service's log when the test ends, so a failure shows it.
struct ShowLog(std::path::PathBuf);

impl Drop for ShowLog {
    fn drop(&mut self) {
        eprintln!(
            "service log:\n{}",
            std::fs::read_to_string(&self.0).unwrap_or_default()
        );
    }
}

/// The server's host name as the test fixture reports it.
fn whoami() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_default()
}
