//! `enzimos-server-trust`: installs or removes a paired server's certificate
//! authority as a system trust anchor. Runs as root through pkexec after an
//! administrator approved it.
//!
//! `install` reads the CA certificate from standard input and refuses one
//! without name constraints limiting it to the server's own names and private
//! addresses. `remove FINGERPRINT` removes the anchor with that SHA-256.

use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::process::ExitCode;

use enzimos_server_link::trust;

fn update() -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/update-ca-trust")
        .env_clear()
        .env("PATH", "/usr/bin")
        .status()
        .map_err(|e| format!("update-ca-trust: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("update-ca-trust failed".into())
    }
}

fn install() -> Result<(), String> {
    let mut pem = String::new();
    std::io::stdin()
        .take(trust::PEM_LIMIT as u64 + 1)
        .read_to_string(&mut pem)
        .map_err(|e| format!("standard input: {e}"))?;
    let checked = trust::check(&pem)?;
    let path = trust::anchor_path(&checked.fingerprint);
    let partial = path.with_extension("partial");
    let _ = std::fs::remove_file(&partial);
    {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            // A planted link in the anchors directory is not followed.
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&partial)
            .map_err(|e| format!("{}: {e}", partial.display()))?;
        // Only the certificate, re-encoded from its DER and limited to server
        // authentication: nothing else in the input reaches the trust store.
        file.write_all(checked.anchor.as_bytes())
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("{}: {e}", partial.display()))?;
    }
    std::fs::rename(&partial, &path).map_err(|e| format!("{}: {e}", path.display()))?;
    update()
}

fn remove(fingerprint: &str) -> Result<(), String> {
    if fingerprint.len() != 64
        || !fingerprint
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("bad fingerprint".into());
    }
    match std::fs::remove_file(trust::anchor_path(fingerprint)) {
        Ok(()) => update(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn main() -> ExitCode {
    if !rustix::process::geteuid().is_root() {
        eprintln!("enzimos-server-trust runs as root through pkexec");
        return ExitCode::FAILURE;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["install"] => install(),
        ["remove", fingerprint] => remove(fingerprint),
        _ => Err("usage: enzimos-server-trust install | remove FINGERPRINT".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
