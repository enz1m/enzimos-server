//! `enzimos-server-link pair` in its own process, with a real HTTPS server.

#[path = "../../enzimos-server-client/tests/common/mod.rs"]
mod common;

use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

use common::Server;
use enzimos_server_link::Paired;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// Runs `enzimos-server-link pair` in its own process, typing the password
/// and then `code` (or the code the server shows).
async fn pair_command(
    server: &Server,
    file: &std::path::Path,
    code: Option<&str>,
    features: &[&str],
) -> (bool, String) {
    let mut child = tokio::process::Command::new(link_binary())
        .arg("pair")
        .arg(format!("localhost:{}", server.addr.port()))
        .arg("anna")
        .arg("anna-laptop")
        .arg(file)
        .args(features)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"correct horse battery\n").await.unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
    let line = stdout.next_line().await.unwrap().unwrap_or_default();
    assert!(line.starts_with("code shown"), "{line}");
    let shown = server.pending_code().await.1;
    let typed = code.map_or(shown, str::to_owned);
    stdin
        .write_all(format!("{typed}\n").as_bytes())
        .await
        .unwrap();
    drop(stdin);
    let output = child.wait_with_output().await.unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// The program under test. `ENZIMOS_SERVER_LINK_BINARY` names another version,
/// to check an older desktop against this server.
fn link_binary() -> std::ffi::OsString {
    std::env::var_os("ENZIMOS_SERVER_LINK_BINARY")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_enzimos-server-link").into())
}

#[tokio::test]
async fn the_command_pairs_and_keeps_the_pairing_private() {
    let server = Server::start().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tower.json");
    let (ok, err) = pair_command(&server, &file, Some("000000"), &["files"]).await;
    // A server code of 000000 is possible.
    assert!(
        ok || err.contains("code-mismatch") && !file.exists(),
        "{err}"
    );
    let (ok, err) = pair_command(&server, &file, None, &["files"]).await;
    assert!(ok, "{err}");
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mut paired: Paired = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    paired.refresh().await.unwrap();
    assert_eq!(paired.info.device.name, "anna-laptop");
}
