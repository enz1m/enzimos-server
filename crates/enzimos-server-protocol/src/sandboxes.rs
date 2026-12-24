//! Sandboxes for coding agents, as `dev.enzim.Sandboxes1` reports them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

macro_rules! sandbox_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

sandbox_type! {
    /// What a sandbox may connect to. Never this server.
    #[derive(Copy)]
    pub enum SandboxReach {
        Nothing,
        Internet,
        InternetAndHome,
    }
}

sandbox_type! {
    #[derive(Copy)]
    pub enum SandboxPhase {
        Starting,
        Running,
        Stopping,
        Stopped,
        /// Its record can't be read. It can only be deleted.
        Damaged,
    }
}

sandbox_type! {
    /// What sandboxes may take, all together unless said otherwise.
    pub struct SandboxLimits {
        pub max_running: u32,
        pub max_existing: u32,
        pub max_running_per_agent: u32,
        pub max_existing_per_agent: u32,
        pub max_keep_days: u32,
        #[ts(type = "number")]
        pub max_memory_mib: u64,
        pub max_cpus: u32,
        #[ts(type = "number")]
        pub max_storage_gib: u64,
        /// Whether a sandbox may be let into the home network.
        pub home_allowed: bool,
    }
}

sandbox_type! {
    pub struct SandboxHost {
        /// Whether the server can run virtual machines at all.
        pub virtualization: bool,
        pub cpus: u32,
        #[ts(type = "number")]
        pub memory_mib: u64,
        #[ts(type = "number")]
        pub storage_gib: u64,
        #[ts(type = "number")]
        pub free_storage_gib: u64,
    }
}

sandbox_type! {
    #[derive(Copy)]
    pub enum SandboxImagePhase {
        Missing,
        Fetching,
        Ready,
    }
}

sandbox_type! {
    pub struct SandboxImage {
        pub phase: SandboxImagePhase,
        #[ts(type = "number")]
        pub fetched_bytes: u64,
        #[ts(type = "number")]
        pub bytes: u64,
        /// The code of why the last download failed.
        pub problem: Option<String>,
    }
}

sandbox_type! {
    /// What a sandbox takes, counted from outside.
    #[derive(Copy)]
    pub struct SandboxLoad {
        /// Of all its processors together.
        pub cpu_percent: f64,
        #[ts(type = "number")]
        pub memory_mib: u64,
        #[ts(type = "number")]
        pub storage_mib: u64,
        /// In both directions.
        #[ts(type = "number")]
        pub network_bytes_per_second: u64,
    }
}

sandbox_type! {
    /// The last ten minutes, one sample every five seconds.
    pub struct SandboxLoads {
        pub samples: Vec<SandboxLoad>,
        /// Since it was started, in both directions.
        #[ts(type = "number")]
        pub network_bytes: u64,
    }
}

sandbox_type! {
    /// A port that something in a sandbox listens on, by its own account.
    pub struct SandboxPort {
        pub port: u16,
        pub program: String,
    }
}

sandbox_type! {
    /// A key that may sign in to a sandbox from another computer.
    pub struct SandboxKey {
        pub fingerprint: String,
        /// Its comment, as whoever added it wrote it.
        pub name: String,
        /// The ID of the account that added it. Without one the agent did, and
        /// the key goes with the agent.
        pub account: Option<String>,
        /// The name of that account. The API adds it.
        pub person: Option<String>,
    }
}

sandbox_type! {
    /// Where other computers reach sandboxes with SSH.
    pub struct SandboxDoor {
        pub port: u16,
        pub account: String,
        /// Empty until the first key is added.
        pub host_key: String,
        /// Whether something else on the server has the port.
        pub closed: bool,
    }
}

sandbox_type! {
    #[serde(deny_unknown_fields)]
    pub struct SandboxKeyAdd {
        /// The public half.
        pub key: String,
    }
}

sandbox_type! {
    #[serde(deny_unknown_fields)]
    pub struct SandboxKeyRemove {
        pub fingerprint: String,
    }
}

sandbox_type! {
    /// What goes into the two files of SSH on the other computer.
    pub struct SandboxSsh {
        pub config: String,
        pub known_hosts: String,
    }
}

sandbox_type! {
    pub struct Sandbox {
        pub id: String,
        pub name: String,
        pub phase: SandboxPhase,
        /// The code of why it can only be deleted: `record-unreadable`, or
        /// `record-newer` when a newer version of the server can start it.
        pub problem: Option<String>,
        /// The agent that made it, or `None` for a person.
        pub owner: Option<String>,
        /// The name of that agent, while it is connected. The API adds it.
        pub agent: Option<String>,
        pub cpus: u32,
        #[ts(type = "number")]
        pub memory_mib: u64,
        #[ts(type = "number")]
        pub disk_gib: u64,
        pub reach: SandboxReach,
        /// The version it was made with, which begins with its day.
        pub image: String,
        pub idle_minutes: u32,
        pub keep_days: u32,
        #[ts(type = "number")]
        pub created_at: i64,
        #[ts(type = "number | null")]
        pub started_at: Option<i64>,
        /// When it is stopped, if nothing happens until then.
        #[ts(type = "number | null")]
        pub stops_at: Option<i64>,
        /// When it is deleted, if it isn't started before.
        #[ts(type = "number | null")]
        pub deleted_at: Option<i64>,
        /// Whether the home's public address is still unknown, so that it has
        /// no internet yet.
        pub waits_for_internet: bool,
        pub load: Option<SandboxLoad>,
        #[ts(type = "number")]
        pub storage_mib: u64,
        /// What its SSH service identifies itself with.
        pub host_key: String,
        pub keys: Vec<SandboxKey>,
    }
}

sandbox_type! {
    pub struct SandboxesOverview {
        pub on: bool,
        /// The code of why none can be used although they are on.
        pub problem: Option<String>,
        pub host: SandboxHost,
        /// In use, or what turning them on starts with.
        pub limits: SandboxLimits,
        pub image: SandboxImage,
        pub ssh: SandboxDoor,
        pub sandboxes: Vec<Sandbox>,
    }
}

sandbox_type! {
    #[serde(deny_unknown_fields)]
    pub struct SandboxCreate {
        pub name: String,
        pub cpus: u32,
        #[ts(type = "number")]
        pub memory_mib: u64,
        #[ts(type = "number")]
        pub disk_gib: u64,
        pub reach: SandboxReach,
        pub idle_minutes: u32,
        pub keep_days: u32,
    }
}

sandbox_type! {
    pub struct SandboxCreated {
        pub id: String,
    }
}

sandbox_type! {
    /// Processors and memory count from the next start, the others at once.
    #[serde(deny_unknown_fields)]
    pub struct SandboxChange {
        pub cpus: u32,
        #[ts(type = "number")]
        pub memory_mib: u64,
        pub reach: SandboxReach,
        pub idle_minutes: u32,
        pub keep_days: u32,
    }
}
