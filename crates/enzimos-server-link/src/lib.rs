//! Server Link: the desktop side of enzimOS Server.
//!
//! It pairs this computer with a server, keeps the server's CA and the device
//! certificate, and uses them for everything after pairing: the device's
//! information and credentials, the event stream that becomes desktop
//! notifications, backups, AI and shares.

pub mod integrations;
pub mod relay;
pub mod service;
pub mod store;
pub mod trust;

pub use enzimos_server_client::*;
