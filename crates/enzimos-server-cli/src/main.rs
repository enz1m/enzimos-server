use std::process::ExitCode;

use enzimos_server_protocol::{API_PREFIX, Health};

const USAGE: &str = "usage: enzimos-server-cli [--url URL] health";

fn main() -> ExitCode {
    let mut url = String::from("http://127.0.0.1:8443");
    let mut command = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--url" => match args.next() {
                Some(value) => url = value,
                None => return usage(),
            },
            "health" if command.is_none() => command = Some(arg),
            _ => return usage(),
        }
    }
    if command.is_none() {
        return usage();
    }
    let endpoint = format!("{}{API_PREFIX}/health", url.trim_end_matches('/'));
    match ureq::get(&endpoint)
        .call()
        .and_then(|mut r| r.body_mut().read_json::<Health>())
    {
        Ok(health) => {
            println!("{} {}", health.status, health.version);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{endpoint}: {e}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}
