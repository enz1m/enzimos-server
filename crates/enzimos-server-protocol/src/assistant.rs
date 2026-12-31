//! The Assistant in the dashboard: its chats and the changes it asks for.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::storage::{AccessLevel, ShareLevel};

macro_rules! api_type {
    ($item:item) => {
        #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
        #[ts(export, export_to = "../../../web/src/lib/api/generated/")]
        #[serde(rename_all = "camelCase")]
        $item
    };
}

api_type! {
/// Why nobody can answer now.
pub enum AssistantProblem {
    NoModel,
    Off,
    /// Local AI may use too little memory for every model.
    MemoryCap,
    Unavailable,
}
}

api_type! {
pub struct AssistantModel {
    pub id: String,
    pub title: String,
}
}

api_type! {
pub struct AssistantChatEntry {
    pub id: String,
    pub title: String,
    #[ts(type = "number")]
    pub updated: i64,
}
}

api_type! {
/// `GET /api/v1/assistant`.
pub struct AssistantOverview {
    pub problem: Option<AssistantProblem>,
    pub models: Vec<AssistantModel>,
    /// The model that answers when none is chosen.
    pub default_model: Option<String>,
    /// The administrator's own chats, newest first.
    pub chats: Vec<AssistantChatEntry>,
}
}

api_type! {
#[derive(Copy)]
pub enum AssistantCardState {
    /// Nothing happens until the administrator allows it.
    Waiting,
    Running,
    Done,
    /// It was started and goes on in the background.
    Started,
    Failed,
    /// The server refused it when it was allowed.
    Refused,
    Declined,
    Expired,
    /// The server doesn't know whether it worked.
    Unknown,
}
}

api_type! {
pub struct AssistantFact {
    pub key: String,
    pub value: String,
}
}

api_type! {
/// What somebody may do in a folder now, and once the card is allowed.
pub struct AssistantAccessChange {
    pub name: String,
    pub now: AccessLevel,
    pub then: AccessLevel,
}
}

api_type! {
/// A change the Assistant asks for. Everything here comes from the server's own plan,
/// nothing from the model's words.
pub struct AssistantCard {
    pub state: AssistantCardState,
    /// What would happen, such as `app-stop`.
    pub action: String,
    /// What it happens to.
    pub name: String,
    pub facts: Vec<AssistantFact>,
    /// The people a folder is shared with, on a card about that.
    pub access: Vec<AssistantAccessChange>,
    /// The access that the card gives, while the person can choose another there.
    pub level: Option<ShareLevel>,
    pub needs_password: bool,
    /// The plan has to be shown before it can be allowed.
    pub review: bool,
    /// The planned operation, if it is one.
    pub operation: Option<String>,
    #[ts(type = "number")]
    pub expires: i64,
    /// The error of a change that failed or was refused.
    pub error: Option<String>,
}
}

api_type! {
/// A place in the dashboard that an answer can open.
#[derive(Copy)]
pub enum AssistantPage {
    App,
    Apps,
    AppStore,
    Backups,
    Developer,
    Devices,
    Files,
    FilesDeleted,
    FilesSnapshots,
    Import,
    LocalAi,
    Pool,
    Pools,
    SettingsAgents,
    SettingsBackup,
    SettingsSystem,
    Shares,
    Users,
    Vms,
}
}

api_type! {
/// Chosen by the server, never by the model.
pub struct AssistantLink {
    pub page: AssistantPage,
    /// The app, pool or shared folder to open there. Without one, the person chooses on the page.
    pub target: Option<String>,
    /// How the dashboard calls the target.
    pub name: Option<String>,
}
}

api_type! {
#[derive(Copy)]
pub enum AssistantShareState {
    Open,
    Closed,
    Locked,
    /// It should be open.
    Failed,
    /// The server couldn't check it.
    Unknown,
}
}

api_type! {
/// Somebody who can use a shared folder, or a device over NFS.
pub struct AssistantSharePerson {
    pub name: String,
    pub you: bool,
    /// In Files on the dashboard, not over the network.
    pub files_only: bool,
}
}

api_type! {
/// A shared folder and who can use it now, as the server knows it.
pub struct AssistantShare {
    pub folder: String,
    /// When it isn't the folder's own name.
    pub shared_as: Option<String>,
    pub state: AssistantShareState,
    /// Everyone can open it without a password.
    pub everyone_opens: bool,
    pub everyone_changes: bool,
    pub open: Vec<AssistantSharePerson>,
    pub change: Vec<AssistantSharePerson>,
    /// They are allowed to, but can't open it yet.
    pub waiting: Vec<String>,
}
}

/// One entry of a chat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../web/src/lib/api/generated/")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AssistantEntry {
    User {
        text: String,
    },
    Answer {
        text: String,
        links: Vec<AssistantLink>,
    },
    /// A section of the server's guide, word for word.
    Guide {
        section: String,
        title: String,
        text: String,
        links: Vec<AssistantLink>,
    },
    /// All shared folders, from the server and not in the model's words.
    Shares {
        shares: Vec<AssistantShare>,
        /// Some folders couldn't be checked and can be missing.
        incomplete: bool,
    },
    /// The Assistant looked at something with this tool.
    Look {
        tool: String,
        about: Option<String>,
    },
    Card {
        card: AssistantCard,
    },
    /// An answer that didn't come, by its error code.
    Problem {
        code: String,
        /// Whom it is about.
        names: Vec<String>,
    },
}

api_type! {
pub struct AssistantItem {
    #[ts(type = "number")]
    pub id: i64,
    #[ts(type = "number")]
    pub at: i64,
    pub entry: AssistantEntry,
}
}

api_type! {
/// `GET /api/v1/assistant/chats/{id}`.
pub struct AssistantChat {
    pub id: String,
    pub title: String,
    pub items: Vec<AssistantItem>,
    /// An answer is being written.
    pub running: bool,
    /// The answer is saved and can still be corrected. Another question can start.
    #[serde(default)]
    pub checking: bool,
    /// What there is of it so far.
    pub partial: String,
}
}

api_type! {
/// `POST /api/v1/assistant/messages`.
pub struct AssistantMessage {
    /// A new chat begins without it.
    #[ts(optional)]
    pub chat: Option<String>,
    pub text: String,
    #[ts(optional)]
    pub model: Option<String>,
    /// It may only look, not ask for changes.
    pub look_only: bool,
}
}

api_type! {
/// `POST /api/v1/assistant/cards/{id}/allow`.
pub struct AssistantAllow {
    #[ts(optional)]
    pub password: Option<String>,
    /// The operation that the person was shown.
    #[ts(optional)]
    pub operation: Option<String>,
}
}

api_type! {
/// `POST /api/v1/assistant/cards/{id}/decline`.
pub struct AssistantDecline {
    /// The operation that the person was shown.
    #[ts(optional)]
    pub operation: Option<String>,
}
}

api_type! {
/// `POST /api/v1/assistant/cards/{id}/access`.
pub struct AssistantCardAccess {
    pub level: ShareLevel,
}
}
