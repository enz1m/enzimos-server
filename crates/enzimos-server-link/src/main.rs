//! `enzimos-server-link`: pairs this computer with an enzimOS Server.
//!
//! `pair` reads the account password and then the code from standard input,
//! one per line, and writes the pairing to a private file. Settings uses the
//! `dev.enzim.ServerLink1` service instead; this command is for scripts and
//! tests.

use std::io::BufRead;
use std::process::ExitCode;

use enzimos_server_link::{Error, PORT, Paired};
use enzimos_server_protocol::DeviceFeature;

const USAGE: &str = "usage:
  enzimos-server-link pair HOST[:PORT] ACCOUNT DEVICE-NAME FILE [FEATURE...]
  enzimos-server-link info FILE
  enzimos-server-link unpair FILE";

fn host_port(value: &str) -> (String, u16) {
    match value.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.starts_with('[') => (
            host.trim_matches(['[', ']']).to_owned(),
            port.parse().unwrap_or(PORT),
        ),
        _ => (value.to_owned(), PORT),
    }
}

fn read_line(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> String {
    lines.next().and_then(Result::ok).unwrap_or_default()
}

fn write_private(path: &str, paired: &Paired) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&serde_json::to_vec_pretty(paired).map_err(std::io::Error::other)?)
}

fn read_paired(path: &str) -> Result<Paired, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{path}: {e}"))
}

async fn run(args: &[String]) -> Result<(), String> {
    match args {
        [cmd, address, account, device, file, features @ ..] if cmd == "pair" => {
            let features = features
                .iter()
                .map(|f| DeviceFeature::parse(f).ok_or_else(|| format!("unknown feature {f}")))
                .collect::<Result<Vec<_>, _>>()?;
            let (host, port) = host_port(address);
            let stdin = std::io::stdin();
            let mut lines = stdin.lock().lines();
            let password = read_line(&mut lines);
            let pairing = enzimos_server_link::start(&host, port, account, &password, None, device)
                .await
                .map_err(|e| e.to_string())?;
            println!(
                "code shown on the server; fingerprint {}",
                pairing.ca_fingerprint()
            );
            let code = read_line(&mut lines);
            let paired = enzimos_server_link::finish(pairing, &code, &features)
                .await
                .map_err(|e| match e {
                    Error::CodeMismatch => "code-mismatch".to_owned(),
                    other => other.to_string(),
                })?;
            write_private(file, &paired).map_err(|e| format!("{file}: {e}"))?;
            println!("paired as device {}", paired.info.device.id);
            Ok(())
        }
        [cmd, file] if cmd == "info" => {
            let mut paired = read_paired(file)?;
            paired.refresh().await.map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&paired.info).map_err(|e| e.to_string())?
            );
            Ok(())
        }
        [cmd, file] if cmd == "unpair" => {
            read_paired(file)?.unpair().await.map_err(|e| e.to_string())
        }
        _ => Err(USAGE.to_owned()),
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
