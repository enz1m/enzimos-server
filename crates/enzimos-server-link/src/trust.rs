//! Trusting a paired server's certificate authority on this computer, so
//! browsers and other apps accept the server's HTTPS certificate.
//!
//! Installing and removing need an administrator; the root helper checks the
//! CA again.

use std::path::PathBuf;

pub use enzimos_server_client::trust::{Checked, PEM_LIMIT, check, names_host};

/// Where trust anchors go; `update-ca-trust` builds the system bundle.
pub const ANCHORS: &str = "/etc/ca-certificates/trust-source/anchors";
/// The root helper, started through pkexec.
pub const HELPER: &str = "/usr/lib/enzimos-server/enzimos-server-trust";

/// The anchor file for a CA with SHA-256 `fingerprint`.
pub fn anchor_path(fingerprint: &str) -> PathBuf {
    PathBuf::from(ANCHORS).join(format!("enzimos-server-{fingerprint}.p11-kit"))
}

/// Whether the CA with `fingerprint` is installed.
pub fn trusted(fingerprint: &str) -> bool {
    anchor_path(fingerprint).is_file()
}

/// Asks for an administrator and installs the CA of the server at `host`.
/// Returns whether it is installed now.
pub async fn install(pem: &str, host: &str) -> Result<bool, String> {
    let checked = check(pem)?;
    if !names_host(&checked, host) {
        return Err(format!("the certificate authority is not for {host}"));
    }
    if trusted(&checked.fingerprint) {
        return Ok(true);
    }
    helper(&["install"], Some(&checked.pem)).await?;
    Ok(trusted(&checked.fingerprint))
}

/// Removes the CA, if it is installed. A CA that fails [`check`] was never
/// installed by this program.
pub async fn remove(pem: &str) -> Result<(), String> {
    let Ok(checked) = check(pem) else {
        return Ok(());
    };
    if !trusted(&checked.fingerprint) {
        return Ok(());
    }
    helper(&["remove", &checked.fingerprint], None).await
}

async fn helper(args: &[&str], input: Option<&str>) -> Result<(), String> {
    use tokio::io::AsyncWriteExt;
    let mut child = tokio::process::Command::new("/usr/bin/pkexec")
        .arg(HELPER)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("pkexec: {e}"))?;
    if let Some(mut stdin) = child.stdin.take()
        && let Some(input) = input
    {
        stdin
            .write_all(input.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
    }
    let output = child.wait_with_output().await.map_err(|e| e.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}
