use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use enzimos_server_api::tls::{Identity, Pki, Renewal};
use enzimos_server_api::{AppState, Config, router};

const USAGE: &str = "usage: enzimos-server-api [--listen ADDR:PORT] [--device-listen ADDR:PORT] [--redirect-listen ADDR:PORT] \
[--ui-dir DIR] [--state-dir DIR] [--console-dir DIR] [--backup-dir DIR] [--ai-socket PATH] [--ai-config PATH] [--ai-models-dir DIR] [--app-ai-listen ADDR:PORT] [--plain-http]";

/// How often the HTTPS certificate is checked for renewal.
const RENEW_CHECK: Duration = Duration::from_secs(60 * 60);

struct Args {
    listen: SocketAddr,
    /// Where paired devices connect with their certificates.
    device_listen: SocketAddr,
    /// Plain HTTP for apps' AI requests; it answers apps' containers only.
    app_ai: Option<SocketAddr>,
    redirect: Option<SocketAddr>,
    plain_http: bool,
    config: Config,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        listen: SocketAddr::from(([0, 0, 0, 0], 443)),
        device_listen: SocketAddr::from(([0, 0, 0, 0], enzimos_server_api::DEVICE_PORT)),
        app_ai: None,
        redirect: None,
        plain_http: false,
        config: Config {
            ui_dir: None,
            state_dir: PathBuf::from("/var/lib/enzimos-server"),
            console_dir: None,
            backup_dir: Some(PathBuf::from("/srv/backups")),
            ai_socket: Some(PathBuf::from("/run/enzimos-server-ai/api.sock")),
            ai_config: Some(PathBuf::from(
                "/var/lib/enzimos-server-ai/config/enzimos/inference.json",
            )),
            ai_models_dir: Some(PathBuf::from("/var/lib/enzimos-server-ai/data/models")),
        },
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--listen" => args.listen = value()?.parse().map_err(|e| format!("--listen: {e}"))?,
            "--device-listen" => {
                args.device_listen = value()?
                    .parse()
                    .map_err(|e| format!("--device-listen: {e}"))?
            }
            "--redirect-listen" => {
                args.redirect = Some(
                    value()?
                        .parse()
                        .map_err(|e| format!("--redirect-listen: {e}"))?,
                )
            }
            "--ui-dir" => args.config.ui_dir = Some(value()?.into()),
            "--state-dir" => args.config.state_dir = value()?.into(),
            "--console-dir" => args.config.console_dir = Some(value()?.into()),
            "--backup-dir" => args.config.backup_dir = Some(value()?.into()),
            "--ai-socket" => args.config.ai_socket = Some(value()?.into()),
            "--ai-config" => args.config.ai_config = Some(value()?.into()),
            "--ai-models-dir" => args.config.ai_models_dir = Some(value()?.into()),
            "--app-ai-listen" => {
                args.app_ai = Some(
                    value()?
                        .parse()
                        .map_err(|e| format!("--app-ai-listen: {e}"))?,
                )
            }
            "--plain-http" => args.plain_http = true,
            "--help" | "-h" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if args.plain_http && !args.listen.ip().is_loopback() {
        return Err("--plain-http is only allowed on a loopback address".into());
    }
    Ok(args)
}

fn now() -> time::OffsetDateTime {
    time::OffsetDateTime::now_utc()
}

/// Redirects every plain-HTTP request to the same host and path over HTTPS.
async fn redirect(https_port: u16, uri: Uri, headers: axum::http::HeaderMap) -> Response {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(|h| {
            h.rsplit_once(':')
                .filter(|(_, p)| p.parse::<u16>().is_ok())
                .map_or(h, |(name, _)| name)
        })
        .unwrap_or("localhost");
    let port = if https_port == 443 {
        String::new()
    } else {
        format!(":{https_port}")
    };
    let path = uri.path_and_query().map_or("/", |p| p.as_str());
    let location = format!("https://{host}{port}{path}");
    match axum::http::HeaderValue::from_str(&location) {
        Ok(value) => (StatusCode::PERMANENT_REDIRECT, [(header::LOCATION, value)]).into_response(),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    if enzimos_server_system::disable_dumps().is_err() {
        return ExitCode::FAILURE;
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let args = match parse_args() {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let mut state = match AppState::open(&args.config).await {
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

    if args.plain_http {
        tracing::warn!(address = %args.listen, "serving plain HTTP for development");
        if let Some(address) = args.app_ai {
            match tokio::net::TcpListener::bind(address).await {
                Ok(listener) => {
                    let app = enzimos_server_api::ai::app_service(state.clone());
                    tokio::spawn(async move {
                        if let Err(e) = axum::serve(listener, app)
                            .with_graceful_shutdown(shutdown_signal())
                            .await
                        {
                            tracing::error!(%e, "app AI listener stopped");
                        }
                    });
                }
                Err(e) => tracing::error!(%e, %address, "cannot listen for apps' AI requests"),
            }
        }
        let listener = match tokio::net::TcpListener::bind(args.listen).await {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("cannot listen on {}: {e}", args.listen);
                return ExitCode::FAILURE;
            }
        };
        enzimos_server_api::dashboard::check_unclean_shutdown(&state).await;
        enzimos_server_api::dashboard::spawn_background(state.clone());
        enzimos_server_api::spawn_setup_guard(state.clone());
        enzimos_server_api::updates::spawn(state.clone());
        enzimos_server_api::apps::spawn(state.clone());
        enzimos_server_api::resume_agent_changes(state.clone()).await;
        let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
        return match axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
        {
            Ok(()) => {
                enzimos_server_api::dashboard::mark_clean_shutdown(&state).await;
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("server stopped: {e}");
                ExitCode::FAILURE
            }
        };
    }

    if rustls::crypto::aws_lc_rs::default_provider()
        .install_default()
        .is_err()
    {
        eprintln!("a TLS crypto provider was already installed");
        return ExitCode::FAILURE;
    }
    let pki = Arc::new(Pki::new(args.config.state_dir.join("tls")));
    if let Err(e) = enzimos_server_api::settings::resume_name(&state, &pki).await {
        eprintln!("cannot resume rename: {}", e.message);
        return ExitCode::FAILURE;
    }
    if let Err(e) = pki.ensure_current(&Identity::current(), now()) {
        eprintln!("cannot prepare the HTTPS certificate: {}", e.message);
        return ExitCode::FAILURE;
    }
    if let Some(dir) = &args.config.console_dir {
        let copied = pki
            .ca_pem()
            .and_then(|pem| enzimos_server_api::write_file(&dir.join("ca.pem"), &pem, 0o644));
        if let Err(e) = copied {
            eprintln!("cannot share the CA with the console: {}", e.message);
            return ExitCode::FAILURE;
        }
    }
    match pki.ca_fingerprint() {
        Ok(fingerprint) => tracing::info!(%fingerprint, "certificate authority"),
        Err(e) => {
            eprintln!("cannot read the certificate authority: {}", e.message);
            return ExitCode::FAILURE;
        }
    }
    let https = match enzimos_server_api::serve::https_config(&pki, &Identity::current()) {
        Ok(config) => config,
        Err(e) => {
            eprintln!("cannot load the HTTPS certificate: {}", e.message);
            return ExitCode::FAILURE;
        }
    };
    let certificates = https.certificates.clone();
    state = state
        .with_pki(pki.clone())
        .with_certificates(certificates.clone())
        .with_device_port(args.device_listen.port());
    enzimos_server_api::app_names::spawn(state.clone());

    // Renews the certificate before expiry or when names or addresses change,
    // and swaps it in without dropping connections.
    let renewing = certificates.clone();
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(RENEW_CHECK);
        interval.tick().await;
        loop {
            interval.tick().await;
            let _guard = enzimos_server_api::settings::RENAME.lock().await;
            if !matches!(pki.pending_name(), Ok(None)) {
                continue;
            }
            let pki = pki.clone();
            let aliases = renewing.clone();
            let renewed = tokio::task::spawn_blocking(move || {
                let identity = Identity::current();
                let r = pki.ensure_current(&identity, now())?;
                if r == Renewal::Issued {
                    aliases.renew_aliases(&pki, &identity)?;
                }
                Ok::<_, enzimos_server_api::error::Error>((r, pki.leaf_pem()?))
            })
            .await;
            match renewed {
                Ok(Ok((Renewal::Issued, (chain, key)))) => {
                    match enzimos_server_api::serve::certified_key(&chain, &key) {
                        Ok(key) => {
                            renewing.set_server(key);
                            tracing::info!("renewed the HTTPS certificate");
                        }
                        Err(e) => {
                            tracing::error!(message = %e.message, "cannot load the renewed HTTPS certificate")
                        }
                    }
                }
                Ok(Ok((Renewal::Unchanged, _))) => {}
                Ok(Err(e)) => tracing::error!(message = %e.message, "certificate renewal failed"),
                Err(e) => tracing::error!(%e, "certificate renewal task failed"),
            }
        }
    });

    let mut redirect_active = false;
    let acme_dir = args.config.state_dir.join("acme");
    if let Some(redirect_addr) = args.redirect {
        let https_port = args.listen.port();
        let app = enzimos_server_api::trusted::challenges(&acme_dir).fallback(
            move |uri: Uri, headers: axum::http::HeaderMap| redirect(https_port, uri, headers),
        );
        match tokio::net::TcpListener::bind(redirect_addr).await {
            Ok(listener) => {
                redirect_active = true;
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown_signal())
                        .await
                    {
                        tracing::error!(%e, address = %redirect_addr, "HTTP redirect listener stopped");
                    }
                });
            }
            Err(e) => tracing::error!(%e, address = %redirect_addr, "cannot listen for HTTP"),
        }
    }
    enzimos_server_api::cloud::start(&mut state, args.config.state_dir.join("cloud"));
    enzimos_server_api::trusted::start(&mut state, acme_dir, redirect_active);
    if let Some(address) = args.app_ai {
        match tokio::net::TcpListener::bind(address).await {
            Ok(listener) => {
                let app = enzimos_server_api::ai::app_service(state.clone());
                tokio::spawn(async move {
                    if let Err(e) = axum::serve(listener, app)
                        .with_graceful_shutdown(shutdown_signal())
                        .await
                    {
                        tracing::error!(%e, "app AI listener stopped");
                    }
                });
            }
            Err(e) => tracing::error!(%e, %address, "cannot listen for apps' AI requests"),
        }
    }
    let listener = match tokio::net::TcpListener::bind(args.listen).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("cannot listen on {}: {e}", args.listen);
            return ExitCode::FAILURE;
        }
    };
    let devices = match tokio::net::TcpListener::bind(args.device_listen).await {
        Ok(listener) => listener,
        Err(e) => {
            eprintln!("cannot listen on {}: {e}", args.device_listen);
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(address = %args.listen, devices = %args.device_listen, "listening");
    enzimos_server_api::dashboard::check_unclean_shutdown(&state).await;
    enzimos_server_api::dashboard::spawn_background(state.clone());
    enzimos_server_api::spawn_setup_guard(state.clone());
    enzimos_server_api::auth::way_back::listen(
        state.clone(),
        std::path::Path::new(enzimos_server_system::way_back::SOCKET),
    );
    enzimos_server_api::updates::spawn(state.clone());
    enzimos_server_api::apps::spawn(state.clone());
    enzimos_server_api::resume_agent_changes(state.clone()).await;
    tokio::spawn(enzimos_server_api::serve::serve(
        devices,
        https.device,
        router(state.clone()),
        shutdown_signal(),
    ));
    enzimos_server_api::serve::serve(
        listener,
        https.browser,
        router(state.clone()),
        shutdown_signal(),
    )
    .await;
    enzimos_server_api::dashboard::mark_clean_shutdown(&state).await;
    ExitCode::SUCCESS
}

async fn shutdown_signal() {
    let mut term = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(term) => term,
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
            return;
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term.recv() => {}
    }
}
