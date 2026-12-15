use std::path::PathBuf;
use std::process::ExitCode;

use enzimos_server_system::query::Disks;
use enzimos_server_system::{BUS_NAME, OBJECT_PATH, Queries, Registry, Service, Store};

const USAGE: &str = "usage: enzimos-server-system [--state-dir DIR] [--allow-user NAME]...";

/// The uid of a local account, from the password database.
fn uid_of(name: &str) -> Option<u32> {
    nix::unistd::User::from_name(name)
        .ok()
        .flatten()
        .map(|user| user.uid.as_raw())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let mut state_dir = PathBuf::from("/var/lib/enzimos-server-system");
    let mut users = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match (arg.as_str(), args.next()) {
            ("--state-dir", Some(dir)) => state_dir = dir.into(),
            ("--allow-user", Some(user)) => users.push(user),
            _ => {
                eprintln!("{USAGE}");
                return ExitCode::from(2);
            }
        }
    }
    let mut allowed = Vec::new();
    for user in &users {
        match uid_of(user) {
            Some(uid) => allowed.push(uid),
            None => {
                eprintln!("no such user: {user}");
                return ExitCode::FAILURE;
            }
        }
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let store = match Store::open(&state_dir.join("operations"), now) {
        Ok(store) => store,
        Err(e) => {
            eprintln!("{}: {e}", state_dir.display());
            return ExitCode::FAILURE;
        }
    };
    // Providers are added as features land.
    let registry = Registry::default();
    let (service, worker) = Service::new(store, registry, allowed);
    let service = service.with_queries(Queries::default().with(Disks));
    let built = zbus::connection::Builder::system()
        .serve_at(OBJECT_PATH, service)
        .name(BUS_NAME)
        .build()
        .await;
    let connection = match built {
        Ok(connection) => connection,
        Err(e) => {
            eprintln!("cannot join the system bus: {e}");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!("serving {BUS_NAME}");
    let worker = tokio::spawn(worker.run(connection.clone()));
    let _ = tokio::signal::ctrl_c().await;
    worker.abort();
    ExitCode::SUCCESS
}
