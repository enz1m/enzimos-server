//! `dev.enzim.ServerSystem1.Vms`: hands a running VM's console to the API.
//!
//! libvirt gives each VM's display a VNC server on a Unix socket only root
//! and QEMU can open. `OpenConsole` connects to it and passes the connected
//! descriptor over D-Bus, so the API can relay it to the browser on the
//! dashboard's own HTTPS port without any VNC port being opened or the API
//! needing access to libvirt.

use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use enzimos_server_vms::domain;

use super::{Vms, virsh};
use crate::service::Error;

pub const INTERFACE: &str = "dev.enzim.ServerSystem1.Vms";

/// The interface object, served at the service's object path.
pub struct Console {
    vms: Vms,
    allowed_uids: Arc<Vec<u32>>,
}

impl Console {
    pub fn new(vms: Vms, allowed_uids: Vec<u32>) -> Self {
        Self {
            vms,
            allowed_uids: Arc::new(allowed_uids),
        }
    }
}

/// The VNC socket of a running VM.
fn vnc_socket(vms: &Vms, name: &str) -> Result<String, Error> {
    vms.find(name).map_err(|r| Error::Refused(r.to_string()))?;
    let live =
        virsh("vm-not-running", &["dumpxml", name]).map_err(|r| Error::Refused(r.to_string()))?;
    domain::vnc_socket(&live)
        .ok_or_else(|| Error::Refused(format!("vm-not-running: {name} is not running")))
}

impl Console {
    async fn authorize(
        &self,
        header: zbus::message::Header<'_>,
        connection: &zbus::Connection,
    ) -> Result<u32, Error> {
        let sender = header
            .sender()
            .ok_or_else(|| Error::AccessDenied("unknown caller".into()))?
            .to_owned();
        let dbus = zbus::fdo::DBusProxy::new(connection).await?;
        let uid = dbus
            .get_connection_unix_user(zbus::names::BusName::Unique(sender))
            .await
            .map_err(|e| Error::AccessDenied(e.to_string()))?;
        if uid != 0 && !self.allowed_uids.contains(&uid) {
            tracing::warn!(uid, "refused a console caller");
            return Err(Error::AccessDenied(
                "this caller may not open consoles".into(),
            ));
        }
        Ok(uid)
    }
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Refused(format!("vm-console-failed: {e}"))
}

fn serial_device(xml: &str, uuid: &str) -> Option<(u32, String)> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    let domain = doc.root_element();
    let id = domain.attribute("id")?.parse().ok()?;
    let child = |tag: &str| domain.children().find(|n| n.has_tag_name(tag));
    if child("uuid")?.text()? != uuid {
        return None;
    }
    let serial = child("devices")?.children().find(|n| {
        n.has_tag_name("serial")
            && n.attribute("type") == Some("pty")
            && n.children()
                .any(|t| t.has_tag_name("target") && t.attribute("port") == Some("0"))
    })?;
    let path = serial
        .children()
        .find(|n| n.has_tag_name("source"))?
        .attribute("path")?;
    let number = path.strip_prefix("/dev/pts/")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, path.into()))
}

fn open_serial(name: &str, uuid: &str) -> Result<OwnedFd, Error> {
    use nix::sys::termios::{self, SetArg};
    use std::os::unix::fs::OpenOptionsExt;
    let device = || {
        let xml = virsh("vm-not-running", &["dumpxml", name]).map_err(failed)?;
        serial_device(&xml, uuid).ok_or_else(|| failed("serial port unavailable"))
    };
    let before = device()?;
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOCTTY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&before.1)
        .map_err(failed)?;
    // A restart can recycle a PTY number between dumpxml and open.
    if device()? != before {
        return Err(failed("serial port changed"));
    }
    // The advisory lock follows the open file description across the D-Bus handoff.
    tty.try_lock().map_err(|_| failed("serial port busy"))?;
    let mut mode = termios::tcgetattr(&tty).map_err(failed)?;
    termios::cfmakeraw(&mut mode);
    termios::tcsetattr(&tty, SetArg::TCSANOW, &mode).map_err(failed)?;
    Ok(tty.into())
}

fn capture_dir() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}

fn capture(name: &str) -> Result<Vec<u8>, Error> {
    let dir = capture_dir().map_err(failed)?;
    let path = dir.path().join("screen");
    crate::storage::run(
        "vm-console-failed",
        "timeout",
        &[
            "-k",
            "1",
            "3",
            "virsh",
            "-c",
            super::CONNECT,
            "-q",
            "screenshot",
            name,
            path.to_str().ok_or_else(|| failed("invalid path"))?,
        ],
    )
    .map_err(failed)?;
    thumbnail(&path)
}

fn thumbnail(path: &std::path::Path) -> Result<Vec<u8>, Error> {
    if path.metadata().map_err(failed)?.len() > 64 << 20 {
        return Err(failed("screen too large"));
    }
    let mut reader = image::ImageReader::open(path)
        .map_err(failed)?
        .with_guessed_format()
        .map_err(failed)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 << 20);
    reader.limits(limits);
    let frame = reader.decode().map_err(failed)?.thumbnail(384, 240);
    let mut png = std::io::Cursor::new(Vec::new());
    frame
        .write_to(&mut png, image::ImageFormat::Png)
        .map_err(failed)?;
    Ok(png.into_inner())
}

#[zbus::interface(name = "dev.enzim.ServerSystem1.Vms")]
impl Console {
    /// A connected stream to the VM's VNC server.
    async fn open_console(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<zbus::OwnedFd, Error> {
        let uid = self.authorize(header, connection).await?;
        let vms = self.vms.clone();
        let stream = tokio::task::spawn_blocking(move || -> Result<UnixStream, Error> {
            let path = vnc_socket(&vms, &name)?;
            UnixStream::connect(&path)
                .map_err(|e| Error::Refused(format!("vm-console-failed: {e}")))
        })
        .await
        .map_err(|e| Error::Refused(format!("internal: {e}")))??;
        tracing::info!(uid, "opened a VM console");
        Ok(OwnedFd::from(stream).into())
    }

    async fn open_serial(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<zbus::OwnedFd, Error> {
        self.authorize(header, connection).await?;
        let vms = self.vms.clone();
        tokio::task::spawn_blocking(move || {
            let (config, _) = vms.find(&name).map_err(|r| Error::Refused(r.to_string()))?;
            open_serial(&name, &config.uuid).map(Into::into)
        })
        .await
        .map_err(failed)?
    }

    async fn screenshot(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<Vec<u8>, Error> {
        static CAPTURES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
        self.authorize(header, connection).await?;
        let slot = tokio::time::timeout(std::time::Duration::from_secs(4), CAPTURES.acquire())
            .await
            .map_err(|_| failed("capture busy"))?
            .map_err(failed)?;
        let vms = self.vms.clone();
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let (config, _) = vms.find(&name).map_err(|r| Error::Refused(r.to_string()))?;
            cached_capture(&name, &config.uuid)
        })
        .await
        .map_err(failed)?
    }
}

/// Client side, for the API.
#[zbus::proxy(
    interface = "dev.enzim.ServerSystem1.Vms",
    default_service = "dev.enzim.ServerSystem1",
    default_path = "/dev/enzim/ServerSystem1"
)]
pub trait ServerVms {
    fn open_serial(&self, name: &str) -> zbus::Result<zbus::OwnedFd>;
    fn screenshot(&self, name: &str) -> zbus::Result<Vec<u8>>;
    fn open_console(&self, name: &str) -> zbus::Result<zbus::OwnedFd>;
}

fn cached_capture(name: &str, uuid: &str) -> Result<Vec<u8>, Error> {
    shared_capture(format!("{name}:{uuid}"), || capture(name))
}

fn shared_capture(
    key: String,
    take: impl FnOnce() -> Result<Vec<u8>, Error>,
) -> Result<Vec<u8>, Error> {
    use std::{
        collections::HashMap,
        sync::{LazyLock, Mutex, OnceLock},
        time::{Duration, Instant},
    };
    struct Entry {
        at: Instant,
        png: OnceLock<Option<Vec<u8>>>,
    }
    static CACHE: LazyLock<Mutex<HashMap<String, Arc<Entry>>>> = LazyLock::new(Mutex::default);
    let mut cache = CACHE.lock().expect("screenshot cache");
    cache.retain(|_, entry| {
        entry.png.get().is_none() || entry.at.elapsed() < Duration::from_secs(4)
    });
    let entry = if let Some(entry) = cache.get(&key) {
        entry.clone()
    } else {
        if cache.len() >= 64 {
            return Err(failed("too many captures"));
        }
        let entry = Arc::new(Entry {
            at: Instant::now(),
            png: OnceLock::new(),
        });
        cache.insert(key, entry.clone());
        entry
    };
    drop(cache);
    entry
        .png
        .get_or_init(|| {
            take()
                .inspect_err(|e| tracing::debug!(%e,"capture failed"))
                .ok()
        })
        .clone()
        .ok_or_else(|| failed("screen unavailable"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_live_first_serial_pty_is_accepted() {
        let xml = "<domain id='3'><uuid>abc</uuid><devices><channel type='pty'><source path='/dev/pts/9'/></channel><serial type='pty'><source path='/dev/pts/7'/><target port='0'/></serial></devices></domain>";
        assert_eq!(serial_device(xml, "abc"), Some((3, "/dev/pts/7".into())));
        assert!(serial_device(xml, "other").is_none());
        for bad in [
            xml.replace(" id='3'", ""),
            xml.replace("port='0'", "port='1'"),
            xml.replace("pts/7", "pts/../tty"),
        ] {
            assert!(serial_device(&bad, "abc").is_none());
        }
    }

    #[test]
    fn concurrent_previews_share_one_capture() {
        let (started, wait) = std::sync::mpsc::channel();
        let first = std::thread::spawn(move || {
            shared_capture("shared".into(), || {
                started.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(30));
                Ok(vec![1, 2, 3])
            })
        });
        wait.recv().unwrap();
        let second = shared_capture("shared".into(), || panic!("duplicate capture")).unwrap();
        assert_eq!(first.join().unwrap().unwrap(), second);
    }

    #[test]
    fn raw_screens_are_private() {
        let dir = capture_dir().unwrap();
        assert_eq!(
            dir.path().metadata().unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn screendump_becomes_a_bounded_png() {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(
            file.path(),
            [b"P6\n800 400\n255\n".as_slice(), &vec![42; 800 * 400 * 3]].concat(),
        )
        .unwrap();
        let png = thumbnail(file.path()).unwrap();
        assert_eq!(image::guess_format(&png).unwrap(), image::ImageFormat::Png);
        let frame = image::load_from_memory(&png).unwrap();
        assert_eq!((frame.width(), frame.height()), (384, 192));
    }
}
