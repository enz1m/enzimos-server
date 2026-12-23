//! The service on the system bus. It takes calls only from root, and can do
//! nothing but handle sandboxes.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::time::Duration;

use enzimos_server_sandboxes::command::Refusal;
use enzimos_server_sandboxes::image::PINNED;
use enzimos_server_sandboxes::manager::{Manager, clean_up};
use enzimos_server_sandboxes::network::Reach;
use enzimos_server_sandboxes::store::{Settings, Span, Store, Wish};
use enzimos_server_sandboxes::{BUS_NAME, OBJECT_PATH};
use tokio::signal::unix::{SignalKind, signal};

const SETTINGS: &str = "/var/lib/enzimos-server-sandboxes/settings.json";
/// How often the rules are checked, also when nothing says that they changed.
const CHECK_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "dev.enzim.ServerSandboxes1.Error")]
enum Error {
    #[zbus(error)]
    ZBus(zbus::Error),
    /// The message starts with a stable code.
    Refused(String),
}

struct Sandboxes(Arc<Manager>);

impl Sandboxes {
    async fn work<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Manager) -> Result<T, Refusal> + Send + 'static,
    ) -> Result<T, Error> {
        let manager = self.0.clone();
        tokio::task::spawn_blocking(move || f(&manager))
            .await
            .map_err(|e| Error::Refused(format!("internal: {e}")))?
            .map_err(|r| Error::Refused(r.to_string()))
    }
}

fn read<'a, T: serde::Deserialize<'a>>(json: &'a str) -> Result<T, Error> {
    serde_json::from_str(json).map_err(|e| Error::Refused(format!("request-invalid: {e}")))
}

fn write(value: &impl serde::Serialize) -> String {
    serde_json::to_string(value).expect("json")
}

#[zbus::interface(name = "dev.enzim.ServerSandboxes1")]
impl Sandboxes {
    /// All sandboxes, as JSON.
    async fn list(&self) -> Result<String, Error> {
        self.work(Manager::list).await.map(|all| write(&all))
    }

    /// Makes a sandbox from a wish in JSON, and returns its record.
    async fn create(&self, wish: String) -> Result<String, Error> {
        let wish: Wish = read(&wish)?;
        let record = self.work(move |m| m.create(&wish)).await?;
        Ok(write(&record))
    }

    /// Returns once the sandbox can be used.
    async fn start(&self, id: String) -> Result<(), Error> {
        self.work(move |m| m.start(&id)).await
    }

    async fn stop(&self, id: String) -> Result<(), Error> {
        self.work(move |m| m.stop(&id)).await
    }

    async fn stop_all(&self) -> Result<(), Error> {
        self.work(|m| m.stop_all(None)).await
    }

    /// Stops all sandboxes of one agent.
    async fn stop_owned(&self, owner: String) -> Result<(), Error> {
        self.work(move |m| m.stop_all(Some(&owner))).await
    }

    /// Notes that somebody did something with a sandbox, so that it runs on.
    async fn touch(&self, id: String) -> Result<(), Error> {
        self.work(move |m| {
            m.touch(&id);
            Ok(())
        })
        .await
    }

    /// Takes `idleMinutes` and `keepDays` in JSON.
    async fn set_span(&self, id: String, span: String) -> Result<(), Error> {
        let span: Span = read(&span)?;
        self.work(move |m| m.set_span(&id, span)).await
    }

    async fn delete(&self, id: String) -> Result<(), Error> {
        self.work(move |m| m.delete(&id)).await
    }

    /// Whether the image is there, as JSON.
    async fn image(&self) -> Result<String, Error> {
        self.work(Manager::image).await.map(|shown| write(&shown))
    }

    /// Returns at once; [`Self::image`] tells how far it is.
    async fn fetch_image(&self) -> Result<(), Error> {
        self.work(Manager::fetch_image).await
    }

    /// `"nothing"`, `"internet"` or `"internetAndHome"`.
    async fn set_reach(&self, id: String, reach: String) -> Result<(), Error> {
        let reach: Reach = read(&write(&reach))?;
        self.work(move |m| m.set_reach(&id, reach)).await
    }
}

/// Programs that write a line for every change of the server's networks, and
/// for every firewall rule that is removed.
const FOLLOWED: [&[&str]; 2] = [
    &["ip", "monitor", "link", "address", "route"],
    &["nft", "monitor", "destroy", "rules"],
];

fn follow(command: &[&str], changed: &SyncSender<()>) -> std::io::Result<()> {
    use std::io::BufRead;
    let mut monitor = std::process::Command::new(command[0])
        .args(&command[1..])
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    let lines = std::io::BufReader::new(monitor.stdout.take().expect("piped")).lines();
    for _ in lines.map_while(Result::ok) {
        let _ = changed.try_send(());
    }
    monitor.wait().map(drop)
}

fn keep_checking(manager: &Manager, changed: &Receiver<()>) -> ! {
    loop {
        let _ = changed.recv_timeout(CHECK_INTERVAL);
        manager.check();
    }
}

fn watch(manager: &Arc<Manager>) {
    let (sender, receiver) = sync_channel(1);
    let checked = manager.clone();
    std::thread::spawn(move || keep_checking(&checked, &receiver));
    for command in FOLLOWED {
        let sender = sender.clone();
        std::thread::spawn(move || {
            loop {
                if let Err(e) = follow(command, &sender) {
                    tracing::warn!(%e, "cannot run {}", command[0]);
                }
                std::thread::sleep(CHECK_INTERVAL);
            }
        });
    }
    let kept = manager.clone();
    std::thread::spawn(move || kept.follow_images());
    let aged = manager.clone();
    std::thread::spawn(move || aged.follow_life());
    let looked_up = manager.clone();
    std::thread::spawn(move || looked_up.follow_public_address());
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let mut asked_to_end = signal(SignalKind::terminate())?;
    let manager = Arc::new(Manager::new(SETTINGS.into(), PINNED.into()));
    watch(&manager);
    let _connection = zbus::connection::Builder::system()
        .serve_at(OBJECT_PATH, Sandboxes(manager.clone()))
        .name(BUS_NAME)
        .build()
        .await?;
    asked_to_end.recv().await;
    tokio::task::spawn_blocking(move || manager.stop_all(None))
        .await?
        .map_err(|e| e.to_string().into())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let only_clean = match std::env::args().nth(1).as_deref() {
        None => false,
        Some("--clean-up") => true,
        Some(_) => {
            eprintln!("usage: enzimos-server-sandboxes [--clean-up]");
            return ExitCode::from(2);
        }
    };
    if let Err(e) = clean_up() {
        tracing::error!(%e, "sandboxes of an earlier run are still there");
        return ExitCode::FAILURE;
    }
    if only_clean {
        return ExitCode::SUCCESS;
    }
    if let Ok(settings) = Settings::read(Path::new(SETTINGS))
        && let Err(e) = Store(&settings).tidy()
    {
        tracing::warn!(%e, "cannot remove an unfinished sandbox");
    }
    match serve().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!(%e, "the service ended");
            ExitCode::FAILURE
        }
    }
}
