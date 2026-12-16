//! Backups with the real restic command against the server's REST backend.

mod common;

use std::path::Path;
use std::process::Output;

use common::Server;
use enzimos_server_link::Paired;
use enzimos_server_protocol::DeviceFeature;
use serde_json::Value;

fn restic_available() -> bool {
    let found = std::process::Command::new("restic")
        .arg("version")
        .output()
        .is_ok();
    if !found {
        assert!(
            std::env::var_os("RESTIC_REQUIRED").is_none(),
            "restic is required for this test"
        );
        eprintln!("restic not installed; skipping");
    }
    found
}

async fn pair(server: &Server, name: &str) -> Paired {
    let pairing = enzimos_server_link::start(
        "localhost",
        server.addr.port(),
        "anna",
        "correct horse battery",
        None,
        name,
    )
    .await
    .unwrap();
    let (_, code) = server.pending_code().await;
    enzimos_server_link::finish(pairing, &code, &[DeviceFeature::Backups])
        .await
        .unwrap()
}

async fn restic(paired: &Paired, dir: &Path, repository: Option<&str>, args: &[&str]) -> Output {
    let (ca, client) = paired.write_tls_files(dir).unwrap();
    tokio::process::Command::new("restic")
        .env("RESTIC_REPOSITORY", paired.restic_repository(repository))
        .env("RESTIC_PASSWORD", "kept on the computer")
        .env("RESTIC_CACHE_DIR", dir.join("cache"))
        .env("HOME", dir)
        .arg("--cacert")
        .arg(ca)
        .arg("--tls-client-cert")
        .arg(client)
        .arg("--no-cache")
        .args(args)
        .output()
        .await
        .unwrap()
}

fn ok(output: &Output) -> String {
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
}

#[tokio::test]
async fn backs_up_append_only_and_restores_on_another_device() {
    if !restic_available() {
        return;
    }
    let server = Server::start().await;
    let laptop = pair(&server, "anna-laptop").await;
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("documents");
    std::fs::create_dir_all(source.join("letters")).unwrap();
    std::fs::write(source.join("letters/one.txt"), "first letter").unwrap();
    std::fs::write(source.join("photo.raw"), vec![7u8; 3 * 1024 * 1024]).unwrap();
    let tls = work.path().join("laptop");
    std::fs::create_dir_all(&tls).unwrap();

    ok(&restic(&laptop, &tls, None, &["init"]).await);
    ok(&restic(&laptop, &tls, None, &["backup", source.to_str().unwrap()]).await);
    let listed = ok(&restic(&laptop, &tls, None, &["snapshots", "--json"]).await);
    let snapshots: serde_json::Value = serde_json::from_str(&listed).unwrap();
    let first = snapshots[0]["short_id"].as_str().unwrap().to_owned();

    // The device's own credentials cannot delete history.
    let refused = restic(&laptop, &tls, None, &["forget", &first, "--prune"]).await;
    assert!(!refused.status.success());
    let listed = ok(&restic(&laptop, &tls, None, &["snapshots", "--json"]).await);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&listed)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A second backup, then cleanup with an administrator's permission.
    std::fs::write(source.join("letters/two.txt"), "second letter").unwrap();
    ok(&restic(&laptop, &tls, None, &["backup", source.to_str().unwrap()]).await);
    server
        .admin(
            "POST",
            &format!("/api/v1/devices/{}/cleanup", laptop.info.device.id),
            None,
        )
        .await;
    ok(&restic(&laptop, &tls, None, &["forget", &first, "--prune"]).await);
    // The administrator can end the window early.
    server
        .admin(
            "DELETE",
            &format!("/api/v1/devices/{}/cleanup", laptop.info.device.id),
            None,
        )
        .await;
    let devices: Value = server.admin("GET", "/api/v1/devices", None).await;
    assert_eq!(devices["devices"][0]["cleanupUntil"], 0);
    assert_eq!(devices["backupsReady"], true);
    let listed = ok(&restic(&laptop, &tls, None, &["snapshots", "--json"]).await);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&listed)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Another computer of the same account restores, and cannot write there.
    let mut replacement = pair(&server, "new-laptop").await;
    replacement.refresh().await.unwrap();
    let theirs = replacement
        .info
        .backups
        .iter()
        .find(|r| !r.own)
        .expect("the old laptop's repository is listed");
    assert_eq!(theirs.device_name, "anna-laptop");
    assert!(theirs.used_bytes > 0);
    let repo = theirs.id.clone();
    let tls2 = work.path().join("replacement");
    std::fs::create_dir_all(&tls2).unwrap();
    let target = work.path().join("restored");
    ok(&restic(
        &replacement,
        &tls2,
        Some(&repo),
        &["restore", "latest", "--target", target.to_str().unwrap()],
    )
    .await);
    let restored = target.join(source.strip_prefix("/").unwrap());
    assert_eq!(
        std::fs::read_to_string(restored.join("letters/two.txt")).unwrap(),
        "second letter"
    );
    assert_eq!(
        std::fs::read(restored.join("photo.raw")).unwrap().len(),
        3 * 1024 * 1024
    );
    let refused = restic(
        &replacement,
        &tls2,
        Some(&repo),
        &["backup", source.to_str().unwrap()],
    )
    .await;
    assert!(!refused.status.success());
}

#[tokio::test]
async fn the_quota_stops_uploads() {
    if !restic_available() {
        return;
    }
    let server = Server::start().await;
    let laptop = pair(&server, "anna-laptop").await;
    server
        .admin(
            "PUT",
            &format!("/api/v1/devices/{}/quota", laptop.info.device.id),
            Some(serde_json::json!({"quotaBytes": 1024 * 1024})),
        )
        .await;
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("big");
    std::fs::create_dir_all(&source).unwrap();
    // Random bytes, which restic cannot compress below the quota.
    let mut noise = vec![0u8; 4 * 1024 * 1024];
    std::io::Read::read_exact(
        &mut std::fs::File::open("/dev/urandom").unwrap(),
        &mut noise,
    )
    .unwrap();
    std::fs::write(source.join("noise.bin"), noise).unwrap();
    ok(&restic(&laptop, work.path(), None, &["init"]).await);
    let refused = restic(
        &laptop,
        work.path(),
        None,
        &["backup", source.to_str().unwrap()],
    )
    .await;
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("507"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

async fn through_relay(socket: &Path, home: &Path, args: &[&str]) -> Output {
    tokio::process::Command::new("restic")
        .env(
            "RESTIC_REPOSITORY",
            format!("rest:http+unix://{}:/", socket.display()),
        )
        .env("RESTIC_PASSWORD", "kept on the computer")
        .env("HOME", home)
        .arg("--no-cache")
        .args(args)
        .output()
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(unsafe_code, reason = "Hands descriptors to the relay.")]
async fn the_relay_carries_restic_from_a_unix_socket() {
    use std::os::fd::IntoRawFd;
    if !restic_available() || rustix::process::geteuid().is_root() {
        return;
    }
    let server = Server::start().await;
    let laptop = pair(&server, "anna-laptop").await;
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("documents");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join("one.txt"), "first letter").unwrap();
    let socket = work.path().join("rest.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket)
        .unwrap()
        .into_raw_fd();
    let pem = |name: &str, text: String| {
        let path = work.path().join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::File::open(path).unwrap().into_raw_fd()
    };
    let ca = pem("ca.pem", laptop.ca_pem.clone());
    let identity = pem(
        "identity.pem",
        format!("{}{}", laptop.certificate, laptop.identity().key),
    );
    let (host, port, repository) = (
        laptop.host.clone(),
        laptop.device_port,
        laptop.info.device.id.clone(),
    );
    tokio::spawn(async move {
        // SAFETY: the three descriptors were just created for the relay alone.
        unsafe {
            enzimos_server_link::relay::run(&host, port, &repository, listener, ca, identity).await
        }
    });
    let home = work.path();
    ok(&through_relay(&socket, home, &["init"]).await);
    ok(&through_relay(&socket, home, &["backup", source.to_str().unwrap()]).await);
    let listed = ok(&through_relay(&socket, home, &["snapshots", "--json"]).await);
    let snapshots: Value = serde_json::from_str(&listed).unwrap();
    let first = snapshots[0]["short_id"].as_str().unwrap().to_owned();
    // Still append-only: the relay adds no rights.
    let refused = through_relay(&socket, home, &["forget", &first, "--prune"]).await;
    assert!(!refused.status.success());
    let target = work.path().join("restored");
    ok(&through_relay(
        &socket,
        home,
        &["restore", &first, "--target", target.to_str().unwrap()],
    )
    .await);
    let restored = target
        .join(source.strip_prefix("/").unwrap())
        .join("one.txt");
    assert_eq!(std::fs::read_to_string(restored).unwrap(), "first letter");
    // The backups ended up in the device's own repository on the server.
    std::fs::create_dir_all(work.path().join("tls")).unwrap();
    let direct = ok(&restic(
        &laptop,
        &work.path().join("tls"),
        None,
        &["snapshots", "--json"],
    )
    .await);
    assert_eq!(
        serde_json::from_str::<Value>(&direct)
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
