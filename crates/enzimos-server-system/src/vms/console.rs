//! `dev.enzim.ServerSystem1.Vms`: hands a running VM's console to the API.
//!
//! libvirt gives each VM's display a VNC server on a Unix socket only root
//! and QEMU can open. `OpenConsole` connects to it and passes the connected
//! descriptor over D-Bus, so the API can relay it to the browser on the
//! dashboard's own HTTPS port without any VNC port being opened or the API
//! needing access to libvirt.

use std::os::fd::OwnedFd;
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

#[zbus::interface(name = "dev.enzim.ServerSystem1.Vms")]
impl Console {
    /// A connected stream to the VM's VNC server.
    async fn open_console(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(connection)] connection: &zbus::Connection,
        name: String,
    ) -> Result<zbus::OwnedFd, Error> {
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
}

/// Client side, for the API.
#[zbus::proxy(
    interface = "dev.enzim.ServerSystem1.Vms",
    default_service = "dev.enzim.ServerSystem1",
    default_path = "/dev/enzim/ServerSystem1"
)]
pub trait ServerVms {
    fn open_console(&self, name: &str) -> zbus::Result<zbus::OwnedFd>;
}
