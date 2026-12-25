//! Virtual machine planning for enzimOS Server.
//!
//! Everything here is pure: it reads host facts from a directory tree it is
//! given and turns a [`VmConfig`](enzimos_server_protocol::VmConfig) into
//! checks, a libvirt domain and the commands that set up its storage. The
//! root service (`enzimos-server-system`) runs the results.
//!
//! VMs run under libvirt's system QEMU driver. libvirt manages QEMU, swtpm,
//! virtiofsd and VFIO binding; the server owns each VM's configuration and
//! regenerates the libvirt domain from it before every start, so libvirt's
//! own copy never drifts from what the dashboard shows.

pub mod backup;
pub mod bootopts;
pub mod computer;
pub mod domain;
pub mod gpu;
pub mod host;
pub mod igd;
pub mod layout;
pub mod names;
pub mod netpolicy;
pub mod passthrough;
pub mod presets;
pub mod schedule;
pub mod stats;
pub mod usb;
pub mod validate;

/// A refusal with a stable code, as the root service reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem(pub &'static str, pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}

pub(crate) fn problem(code: &'static str, detail: impl Into<String>) -> Problem {
    Problem(code, detail.into())
}

pub const GIB: u64 = 1024 * 1024 * 1024;
pub const MIB: u64 = 1024 * 1024;
