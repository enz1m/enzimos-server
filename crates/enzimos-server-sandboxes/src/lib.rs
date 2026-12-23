//! Throwaway virtual machines for coding agents on enzimOS Server.
//!
//! Code in a sandbox counts as hostile. Each one is a Firecracker virtual
//! machine in a network namespace of its own; [`network`] decides what it may
//! reach, and [`manager::Manager`] makes, starts, stops and deletes them.

pub mod clock;
pub mod command;
pub mod firewall;
pub mod forwarding;
pub mod image;
pub mod life;
pub mod link;
pub mod machine;
pub mod manager;
pub mod network;
pub mod store;
pub mod surroundings;

/// The service's name on the system bus.
pub const BUS_NAME: &str = "dev.enzim.ServerSandboxes1";
pub const OBJECT_PATH: &str = "/dev/enzim/ServerSandboxes1";
