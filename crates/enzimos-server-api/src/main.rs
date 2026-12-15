use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;

use enzimos_server_api::{AppState, Config, router};

const USAGE: &str =
    "usage: enzimos-server-api [--listen ADDR:PORT] [--ui-dir DIR] [--state-dir DIR]";

struct Args {
    listen: SocketAddr,
    config: Config,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        listen: SocketAddr::from(([127, 0, 0, 1], 8443)),
        config: Config {
            ui_dir: None,
            state_dir: PathBuf::from("/var/lib/enzimos-server"),
        },
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--listen" => args.listen = value()?.parse().map_err(|e| format!("--listen: {e}"))?,
            "--ui-dir" => args.config.ui_dir = Some(value()?.into()),
            "--state-dir" => args.config.state_dir = value()?.into(),
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(args)
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let state = match AppState::open(&args.config).await {
        Ok(state) => state,
        Err(e) => {
            eprintln!(
                "cannot open state in {}: {}",
                args.config.state_dir.display(),
                e.message
            );
            return ExitCode::FAILURE;
        }
    };
    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("cannot listen on {}: {e}", args.listen);
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(address = %args.listen, "listening");
    let shutdown = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    let app = router(state).into_make_service_with_connect_info::<SocketAddr>();
    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
    {
        eprintln!("server stopped: {e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
