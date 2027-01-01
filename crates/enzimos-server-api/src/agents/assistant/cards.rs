//! The changes the Assistant asks for. A card is made from the server's finished plan and shows
//! that plan, never the model's words. It is carried out once, exactly as planned, when the
//! administrator whose chat it is clicks on it in time.

use std::time::Duration;

use axum::http::StatusCode;
use enzimos_server_protocol::{
    AgentLevel, AssistantAccessChange, AssistantAllow, AssistantCard, AssistantCardState as State,
    AssistantDecline, AssistantFact, Operation, OperationRequest, OperationState, OperationSubmit,
    ShareLevel,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::super::decide::{Decision, decide};
use super::super::look::plain;
use super::super::work::cancel;
use super::{Item, items, missing, put, talk, tools};
use crate::auth::confirm_password;
use crate::error::{Error, Result};
use crate::operations::{self, Caller};
use crate::{AppState, cloud};

/// How long a card can be allowed.
pub(super) const VALID: i64 = 10 * 60;
const EACH: Duration = Duration::from_secs(1);
/// Questions without an answer before they are asked less often.
const SILENCE: u32 = 300;
const SELDOM: Duration = Duration::from_secs(15);

/// Saves everything off-site. It isn't an operation of the root service.
pub(super) const OFF_SITE: &str = "backup-off-site";
pub(super) const MKDIR: &str = "files-mkdir";

/// A change a tool worked out, before the server planned it.
pub(super) struct Wish {
    /// What happens, such as `app-stop`.
    pub action: &'static str,
    /// What it happens to, as people know it.
    pub name: String,
    pub operation: &'static str,
    pub params: Value,
    pub facts: Vec<(&'static str, String)>,
    pub access: Vec<AssistantAccessChange>,
    /// The access it gives, when the other one would change something too.
    pub level: Option<ShareLevel>,
    /// The answer unless the person wants it, as somebody would only lose access.
    pub already: Option<Value>,
}

/// These can't be undone, so they need the password also where the dashboard's own page
/// takes a second click.
const FOR_GOOD: &[&str] = &[
    "vm-delete",
    "app-delete",
    "folder-delete",
    "pool-delete",
    "disk-erase",
];

/// Changes whose card alone says everything about them.
const PLAIN: &[&str] = &[
    "app-control",
    "vm-power",
    "app-configure",
    "app-update",
    "dataset-create",
    "smart-folder-create",
    "snapshot-create",
    "smart-folder-snapshot",
    "vm-snapshot",
    "vm-backup",
];

const STATES: [(&str, State); 9] = [
    ("waiting", State::Waiting),
    ("running", State::Running),
    ("done", State::Done),
    ("started", State::Started),
    ("failed", State::Failed),
    ("refused", State::Refused),
    ("declined", State::Declined),
    ("expired", State::Expired),
    ("unknown", State::Unknown),
];

fn state_name(state: State) -> &'static str {
    let found = STATES.iter().find(|(_, known)| *known == state);
    found.expect("every state has a name").0
}

fn state_of(item: &Item, now: i64) -> Option<State> {
    let name = item.state.as_deref()?;
    let (_, state) = STATES.iter().find(|(known, _)| *known == name)?;
    Some(match state {
        State::Waiting if now >= item.at + VALID => State::Expired,
        state => *state,
    })
}

pub(super) fn shown(item: &Item, now: i64) -> Option<AssistantCard> {
    let data = &item.data;
    let text = |value: &Value| value.as_str().map(str::to_owned);
    Some(AssistantCard {
        state: state_of(item, now)?,
        action: text(&data["action"])?,
        name: text(&data["name"])?,
        facts: serde_json::from_value::<Vec<AssistantFact>>(data["facts"].clone()).ok()?,
        access: serde_json::from_value(data["access"].clone()).unwrap_or_default(),
        level: serde_json::from_value(data["level"].clone()).unwrap_or_default(),
        needs_password: data["password"] == true,
        review: data["review"] == true,
        operation: text(&data["operation"]),
        expires: item.at + VALID,
        error: text(&data["error"]),
    })
}

fn has_only(plan: &Value, known: &[&str]) -> bool {
    plan.as_object()
        .is_some_and(|plan| plan.keys().all(|key| known.contains(&key.as_str())))
}

/// Whether the plan is the change that was asked for and has nothing in it that nobody thought
/// about showing. `None` if not, otherwise whether it is an ordinary one.
fn known(wish: &Wish, plan: &Value) -> Option<bool> {
    let asked = &wish.params;
    let same = |fields: &[&str]| fields.iter().all(|field| plan[*field] == asked[*field]);
    let vm = |action: &str| {
        plan["vm"]["name"] == asked["name"]
            && plan["vm"]["action"] == action
            && has_only(&plan["vm"], &["name", "action", "uuid", "pool"])
    };
    let smart = || {
        // The server adds who the people are, and nothing else.
        let mut params = plan["params"].clone();
        if let Some(params) = params.as_object_mut() {
            params.remove("principals");
        }
        params == *asked && plan["operation"] == wish.operation
    };
    let fits = match wish.operation {
        "dataset-create" => {
            same(&["pool", "name"])
                && has_only(
                    plan,
                    &["pool", "name", "dataset", "path", "kind", "quotaGiB"],
                )
                && plan["quotaGiB"].is_null()
        }
        "dataset-change" => {
            same(&["action", "dataset"])
                && has_only(
                    plan,
                    &[
                        "action",
                        "dataset",
                        "kind",
                        "identity",
                        "affectedBytes",
                        "request",
                    ],
                )
                && (plan["request"].is_null() || plan["request"] == *asked)
        }
        "share-set" => {
            same(&["name", "guest", "expectedAccounts"])
                && plan["share"]["access"] == asked["access"]
                && plan["share"]["source"] == asked["dataset"]
                && has_only(
                    plan,
                    &[
                        "name",
                        "path",
                        "readOnly",
                        "recycleDays",
                        "guest",
                        "replaces",
                        "expectedAccounts",
                        "share",
                        "effective",
                        "requiresSignIn",
                        "accessChanges",
                        "basis",
                    ],
                )
        }
        "share-remove" => same(&["name"]) && has_only(plan, &["name", "source", "keeps"]),
        "app-install" => {
            same(&["id", "pool", "gpu", "coral"])
                && plan["choices"] == asked["storage"]
                && plan["envKeys"] == json!([])
                && plan["advanced"].is_null()
                && plan["lanAddress"].is_null()
                && has_only(
                    plan,
                    &[
                        "id",
                        "name",
                        "version",
                        "sha256",
                        "installDigest",
                        "pool",
                        "dataset",
                        "path",
                        "storage",
                        "choices",
                        "createShares",
                        "gpu",
                        "coral",
                        "lanAddress",
                        "lanNetwork",
                        "webPort",
                        "envKeys",
                        "envToken",
                        "memoryMb",
                        "advanced",
                        "webUrl",
                        "lanPorts",
                        "images",
                        "capabilities",
                        "hostNetwork",
                        "vpnTunnel",
                        "ai",
                        "existingData",
                        "stepIds",
                    ],
                )
        }
        "app-remove" => {
            same(&["id"])
                && (plan["removeLocalOnly"] == true || same(&["keepData"]))
                && has_only(
                    plan,
                    &[
                        "id",
                        "name",
                        "keepData",
                        "removeLocalOnly",
                        "dataset",
                        "installation",
                        "stepIds",
                    ],
                )
        }
        "vm-delete" => {
            vm("delete")
                && has_only(
                    plan,
                    &[
                        "vm",
                        "generation",
                        "snapshotInventory",
                        "erases",
                        "changes",
                        "commands",
                        "warnings",
                    ],
                )
        }
        "vm-backup" => {
            vm("backup")
                && plan["vm"]["pool"] == asked["pool"]
                && has_only(plan, &["vm", "changes", "warnings"])
        }
        "pool-destroy" => {
            same(&["name", "confirm"])
                && has_only(
                    plan,
                    &[
                        "name",
                        "confirm",
                        "identity",
                        "kind",
                        "destroys",
                        "unreadable",
                        "dependents",
                        "disks",
                        "stepIds",
                    ],
                )
        }
        "disk-erase" => {
            same(&["disk"])
                && has_only(
                    plan,
                    &[
                        "disk",
                        "device",
                        "contents",
                        "disks",
                        "role",
                        "erases",
                        "stepIds",
                        "vmPoolWarning",
                    ],
                )
        }
        "smart-folder-create"
        | "smart-folder-snapshot"
        | "smart-folder-delete"
        | "smart-folder-share" => {
            smart()
                && has_only(
                    plan,
                    &[
                        "params",
                        "revision",
                        "layout",
                        "operation",
                        "interrupted",
                        "replacement",
                    ],
                )
                && (asked["replaceAccess"] == true) == plan.get("replacement").is_some()
                && plan.get("replacement").is_none_or(|change| {
                    wish.operation == "smart-folder-share"
                        && has_only(change, &["files", "deletedAccounts", "gains", "loses"])
                        && change["files"].is_u64()
                        && change["deletedAccounts"] == 0
                        && change["loses"] == json!([])
                        && change["gains"].as_array().is_some_and(|names| {
                            names
                                .iter()
                                .all(|name| wish.access.iter().any(|a| name == &a.name))
                        })
                })
        }
        "smart-pool-destroy" => {
            smart()
                && has_only(
                    plan,
                    &[
                        "params",
                        "revision",
                        "layout",
                        "operation",
                        "interrupted",
                        "appStorage",
                        "vms",
                        "vmsUnreadable",
                    ],
                )
        }
        "vm-power" => {
            let mut calm = plan.clone();
            calm["warnings"] = json!([]);
            decide(AgentLevel::Everyday, "vm-power", asked, &calm) != Decision::Never
                && plan["warnings"].is_array()
        }
        // The same check as for agents that act on their own.
        operation => match decide(AgentLevel::Everyday, operation, asked, plan) {
            Decision::Run => return Some(true),
            Decision::Ask => return Some(false),
            Decision::Never => return None,
        },
    };
    let quiet = plan["warnings"]
        .as_array()
        .is_none_or(|warnings| warnings.is_empty());
    let risky = asked["action"] == "force-off";
    // Asking for this risk takes a box of its own, which only the page has.
    (fits && plan["vmPoolWarning"].is_null()).then_some(quiet && !risky)
}

/// Plans the change and puts up its card. Returns what the model may know about it.
pub(super) async fn put_up(
    state: &AppState,
    who: &Caller,
    chat: &str,
    call: &Value,
    wish: Wish,
    by_description: bool,
) -> Result<String> {
    let (now, of) = (state.now(), chat.to_owned());
    let before = state.store.run(move |conn| items(conn, &of)).await?;
    let same = |item: &Item| {
        item.data["action"] == wish.action
            && item.data["name"] == wish.name
            && item.data["params"] == wish.params
    };
    let mut open = before
        .iter()
        .filter(|item| item.kind == "card" && same(item));
    match open.find_map(|item| {
        state_of(item, now).filter(|state| matches!(state, State::Waiting | State::Running))
    }) {
        Some(State::Waiting) => {
            return Err(refused(
                "The card for this is already there and waits for the person's click.",
            ));
        }
        Some(_) => return Err(refused("The server is already doing this.")),
        None => {}
    }
    let (data, operation) = prepared(state, who, call, wish, by_description).await?;
    let result = data["result"].as_str().unwrap_or_default().to_owned();
    let chat = chat.to_owned();
    state
        .store
        .run(move |conn| {
            put(
                conn,
                now,
                &chat,
                "card",
                &data,
                Some(state_name(State::Waiting)),
                operation.as_deref(),
            )
        })
        .await?;
    Ok(result)
}

/// What is kept of a card, with its planned operation.
async fn prepared(
    state: &AppState,
    who: &Caller,
    call: &Value,
    mut wish: Wish,
    by_description: bool,
) -> Result<(Value, Option<String>)> {
    let mut data = json!({
        "call": call,
        "action": wish.action,
        "name": plain(&wish.name),
        "params": wish.params,
        "facts": wish.facts.iter()
            .map(|(key, value)| json!({"key": key, "value": plain(value)}))
            .collect::<Vec<_>>(),
        "access": wish.access,
        "level": wish.level,
    });
    let mut operation = None;
    if wish.operation == MKDIR {
        data["files"] = json!(true);
    } else if wish.operation != OFF_SITE {
        let request = OperationRequest {
            operation: wish.operation.into(),
            params: wish.params.clone(),
        };
        let planned = match operations::plan(state, who.clone(), request).await {
            Err(e)
                if wish.operation == "smart-folder-share"
                    && wish.action == "share-change"
                    && e.code == "smart-folder-people" =>
            {
                wish.params["replaceAccess"] = true.into();
                data["params"] = wish.params.clone();
                let retry = OperationRequest {
                    operation: wish.operation.into(),
                    params: wish.params.clone(),
                };
                operations::plan(state, who.clone(), retry).await?
            }
            result => result?,
        };
        let Some(ordinary) = known(&wish, &planned.plan) else {
            tracing::warn!(
                operation = wish.operation,
                "the Assistant can't show this plan in full"
            );
            cancel(state, &planned.id).await;
            return Err(refused(
                "This one needs the dashboard's own page. Tell the person to do it there.",
            ));
        };
        let password = planned.needs_password || FOR_GOOD.contains(&wish.action);
        if password && by_description {
            cancel(state, &planned.id).await;
            return Err(refused("Ask the person to name the target of this change."));
        }
        data["password"] = json!(password);
        data["review"] = json!(password || !ordinary || !PLAIN.contains(&wish.operation));
        data["operation"] = json!(planned.id);
        data["digest"] = json!(planned.plan_sha256);
        operation = Some(planned.id);
    }
    data["result"] = json!(
        "Not done yet. A card now asks the person to allow it. Nothing changes until they click on it."
    );
    Ok((data, operation))
}

/// Plans a waiting card again with the access that the person chose on it.
pub(super) async fn choose(
    state: &AppState,
    who: Caller,
    id: i64,
    level: ShareLevel,
) -> Result<()> {
    let (_, old) = waiting(state, who.signed_in.account.id, id).await?;
    if old["level"].is_null() {
        return Err(over());
    }
    if old["level"] == json!(level) {
        return Ok(());
    }
    let mut call = old["call"].clone();
    call["arguments"]["access"] = json!(level);
    let wish = tools::shared_with(state, &who, &call["arguments"]).await?;
    let (data, operation) = prepared(state, &who, &call, wish, false).await?;
    let (before, planned) = (old["operation"].clone(), operation.clone());
    let kept = state
        .store
        .run(move |conn| {
            let changed = conn.execute(
                "UPDATE assistant_items SET data = ?1, operation = ?2
                 WHERE id = ?3 AND state = ?4 AND operation = ?5",
                params![
                    data.to_string(),
                    operation,
                    id,
                    state_name(State::Waiting),
                    before.as_str()
                ],
            )?;
            if changed == 0 { Err(over()) } else { Ok(()) }
        })
        .await;
    let unused = match kept {
        Ok(()) => old["operation"].as_str(),
        Err(_) => planned.as_deref(),
    };
    if let Some(unused) = unused {
        cancel(state, unused).await;
    }
    kept
}

fn refused(text: &str) -> Error {
    Error::new(StatusCode::CONFLICT, "agent-refused", text)
}

fn changed() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "assistant-card-changed",
        "This is not as the card said any more. Ask the Assistant again.",
    )
}

fn over() -> Error {
    Error::new(
        StatusCode::CONFLICT,
        "assistant-card-over",
        "This can't be allowed any more. Ask the Assistant again.",
    )
}

/// The card and its chat, if it is `owner`'s and still waits.
async fn waiting(state: &AppState, owner: i64, id: i64) -> Result<(String, Value)> {
    let now = state.now();
    state
        .store
        .run(move |conn| {
            let (chat, at, data, step): (String, i64, String, String) = conn
                .query_row(
                    "SELECT i.chat, i.at, i.data, i.state FROM assistant_items i
                     JOIN assistant_chats c ON c.id = i.chat
                     WHERE i.id = ?1 AND i.kind = 'card' AND c.owner = ?2",
                    params![id, owner],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?
                .ok_or_else(missing)?;
            if step != state_name(State::Waiting) || now >= at + VALID {
                return Err(over());
            }
            Ok((chat, serde_json::from_str(&data).map_err(Error::internal)?))
        })
        .await
}

/// Whether the person saw this operation on the card. One with a switch can have another since.
fn seen(data: &Value, operation: Option<&str>) -> Result<()> {
    let same = match operation {
        Some(shown) => data["operation"] == shown,
        None => data["level"].is_null(),
    };
    if same { Ok(()) } else { Err(changed()) }
}

/// Takes the card with this operation from waiting to `to`, which only one request can do.
async fn turn(state: &AppState, id: i64, data: &Value, to: State) -> Result<()> {
    let operation = data["operation"].as_str().map(str::to_owned);
    state
        .store
        .run(move |conn| {
            let changed = conn.execute(
                "UPDATE assistant_items SET state = ?1
                 WHERE id = ?2 AND state = ?3 AND operation IS ?4",
                params![state_name(to), id, state_name(State::Waiting), operation],
            )?;
            if changed == 0 { Err(over()) } else { Ok(()) }
        })
        .await
}

pub(super) async fn allow(
    state: &AppState,
    who: Caller,
    id: i64,
    AssistantAllow {
        password,
        operation,
    }: AssistantAllow,
) -> Result<()> {
    let owner = who.signed_in.account.id;
    let (chat, data) = waiting(state, owner, id).await?;
    seen(&data, operation.as_deref())?;
    if data["password"] == true {
        if !who.signed_in.local {
            return Err(Error::password_unavailable());
        }
        let password = password.clone().unwrap_or_default();
        confirm_password(state, &who.signed_in, &who.client, password).await?;
        // Checking a password takes a moment.
        waiting(state, owner, id).await?;
    }
    turn(state, id, &data, State::Running).await?;
    let state = state.clone();
    // On its own, so that a closed page can't leave it half done.
    let work = tokio::spawn(async move {
        let started = match data["operation"].as_str() {
            Some(operation) if data["review"] == true && !as_shown(&state, &who, &data).await => {
                cancel(&state, operation).await;
                Err(changed())
            }
            Some(operation) => {
                let submit = OperationSubmit {
                    plan_sha256: data["digest"].as_str().unwrap_or_default().into(),
                    password,
                    vm_pool_warning: None,
                };
                operations::submit(&state, who.clone(), operation.into(), submit)
                    .await
                    .map(|_| Some(operation.to_owned()))
            }
            None if data["files"] == true && !same_place(&state, &who, &data).await => {
                Err(changed())
            }
            None if data["files"] == true => {
                let params = &data["params"];
                let share = params["share"].as_str().ok_or_else(over)?;
                crate::files::change_in_share(
                    &state,
                    &who.signed_in,
                    share,
                    "mkdir",
                    params.clone(),
                )
                .await
                .map(|_| None)
            }
            None if data["action"] == OFF_SITE => off_site(&state, &who).await.map(|()| None),
            None => Err(over()),
        };
        match started {
            Ok(operation) => {
                let (state, chat) = (state.clone(), chat.clone());
                tokio::spawn(async move {
                    let end = match operation {
                        Some(operation) => follow(&state, &operation).await,
                        None if data["files"] == true => (State::Done, None),
                        None => (State::Started, None),
                    };
                    // Before the end shows, so that a page never sees the chat at rest between.
                    let place = state.assistant.take(owner);
                    if let Ok(place) = &place {
                        place.is_for(&chat);
                    }
                    settle(&state, id, &chat, end).await;
                    // Another change of the chat may have held it while it ended too.
                    if let Ok(place) = place.or_else(|_| state.assistant.take(owner)) {
                        talk::go_on(&state, place, who, chat).await;
                    }
                });
                Ok(())
            }
            // Without an answer it may have been queued all the same.
            Err(e) if e.code == "internal" => {
                let operation = data["operation"].as_str().unwrap_or_default().to_owned();
                let (state, chat) = (state.clone(), chat.clone());
                tokio::spawn(async move {
                    let end = if operation.is_empty() || cancel(&state, &operation).await {
                        (State::Failed, Some(e.code.into()))
                    } else {
                        follow(&state, &operation).await
                    };
                    settle(&state, id, &chat, end).await;
                });
                Ok(())
            }
            Err(e) => {
                let end = (State::Refused, Some(e.code.to_owned()));
                settle(&state, id, &chat, end).await;
                Err(e)
            }
        }
    });
    work.await.map_err(Error::internal)?
}

/// Whether the shared folder is still on the pool that the card shows.
async fn same_place(state: &AppState, who: &Caller, data: &Value) -> bool {
    let shares = crate::files::visible_shares(state, &who.signed_in).await;
    let shares = shares.unwrap_or_default();
    let mut shares = shares.as_array().into_iter().flatten();
    let share = shares.find(|share| share["name"] == data["params"]["share"]);
    let shown = data["name"].as_str().and_then(|name| name.split_once('/'));
    share.is_some_and(|share| {
        share["pool"].is_null() || share["pool"].as_str() == shown.map(|s| s.0)
    })
}

/// Whether the same change would still do what the person was shown.
async fn as_shown(state: &AppState, who: &Caller, data: &Value) -> bool {
    let id = data["operation"].as_str().unwrap_or_default().to_owned();
    let Ok(shown) = operations::status(state, id).await else {
        return false;
    };
    let request = OperationRequest {
        operation: shown.operation.clone(),
        params: data["params"].clone(),
    };
    let Ok(now) = operations::plan(state, who.clone(), request).await else {
        return false;
    };
    cancel(state, &now.id).await;
    let steady = |mut plan: Value| {
        // These differ each time, or grow while people use the server.
        if let Some(plan) = plan.as_object_mut() {
            plan.remove("envToken");
            plan.remove("affectedBytes");
        }
        plan
    };
    steady(now.plan) == steady(shown.plan)
}

async fn off_site(state: &AppState, who: &Caller) -> Result<()> {
    cloud::back_up_now(state).await?;
    let (now, actor, client) = (
        state.now(),
        who.signed_in.account.name.clone(),
        who.client.clone(),
    );
    state
        .store
        .run(move |conn| {
            crate::store::audit_agent(conn, now, &actor, super::NAME, "cloud-backup", &client)
        })
        .await
}

pub(super) async fn decline(
    state: &AppState,
    who: Caller,
    id: i64,
    AssistantDecline { operation }: AssistantDecline,
) -> Result<()> {
    let (chat, data) = waiting(state, who.signed_in.account.id, id).await?;
    seen(&data, operation.as_deref())?;
    turn(state, id, &data, State::Declined).await?;
    if let Some(operation) = data["operation"].as_str() {
        cancel(state, operation).await;
    }
    tell(state, &chat, id, &data, State::Declined, None).await;
    Ok(())
}

/// Waits for the end of a submitted change, however long the server gives no answer.
async fn follow(state: &AppState, id: &str) -> (State, Option<String>) {
    let mut silent = 0;
    loop {
        match operations::status(state, id.into()).await {
            Ok(operation) => {
                silent = 0;
                // It was never submitted, and nobody will do that now.
                if operation.state == OperationState::Planned && cancel(state, id).await {
                    return (State::Expired, None);
                }
                if let Some(end) = ended(&operation) {
                    return end;
                }
            }
            Err(e) => {
                silent += 1;
                if silent >= SILENCE && !matches!(e.code, "internal" | "unavailable") {
                    return (State::Unknown, None);
                }
            }
        }
        tokio::time::sleep(if silent < SILENCE { EACH } else { SELDOM }).await;
    }
}

fn ended(operation: &Operation) -> Option<(State, Option<String>)> {
    // These only queue the work, which then goes on for a while.
    let queues = operation.operation == "vm-backup";
    match operation.state {
        OperationState::Completed if queues => Some((State::Started, None)),
        OperationState::Completed => Some((State::Done, None)),
        OperationState::Failed => Some((State::Failed, operation.error.clone())),
        OperationState::Cancelled => Some((State::Expired, None)),
        OperationState::Uncertain => Some((State::Unknown, operation.error.clone())),
        OperationState::Planned | OperationState::Queued | OperationState::Running => None,
    }
}

/// Keeps how a change ended, on its card and for the model.
async fn settle(state: &AppState, id: i64, chat: &str, (end, error): (State, Option<String>)) {
    let why = error.clone();
    let data = state
        .store
        .run(move |conn| {
            let data: Option<String> = conn
                .query_row(
                    "UPDATE assistant_items SET state = ?1, data = json_set(data, '$.error', ?2)
                     WHERE id = ?3 RETURNING data",
                    params![state_name(end), why, id],
                    |r| r.get(0),
                )
                .optional()?;
            Ok(data)
        })
        .await;
    match data {
        Ok(Some(data)) => {
            let data: Value = serde_json::from_str(&data).unwrap_or_default();
            tell(state, chat, id, &data, end, error.as_deref()).await;
        }
        Ok(None) => {}
        Err(e) => tracing::error!(error = %e.message, "the end of a change isn't on its card"),
    }
}

async fn tell(
    state: &AppState,
    chat: &str,
    id: i64,
    data: &Value,
    end: State,
    error: Option<&str>,
) {
    let how = match end {
        State::Done => "The person allowed it and it is done",
        State::Started => "The person allowed it. It was started and goes on in the background",
        State::Declined => "The person did not allow it. Nothing changed",
        State::Expired => "It was not allowed in time. Nothing changed",
        State::Failed => "The person allowed it, but it failed",
        State::Refused => "The person allowed it, but the server refused it. Nothing changed",
        _ => "Nobody knows whether it worked. Look before you try it again",
    };
    let error = error
        .map(|code| format!(" ({})", plain(code)))
        .unwrap_or_default();
    let text = format!("{} {}: {how}{error}.", word(data), data["name"]);
    if let Err(e) = super::add(state, chat, "event", json!({"text": text, "card": id})).await {
        tracing::warn!(error = %e.message, "the Assistant doesn't know how a change ended");
    }
}

fn word(data: &Value) -> &str {
    data["action"].as_str().unwrap_or_default()
}

/// Whether a card of the chat still waits or is being carried out.
pub(super) fn open(items: &[Item], now: i64) -> bool {
    items
        .iter()
        .filter_map(|item| state_of(item, now))
        .any(|state| matches!(state, State::Waiting | State::Running))
}

/// Goes on with the changes that were under way when this service stopped.
pub(crate) async fn resume(state: AppState) {
    let kept = state
        .store
        .run(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, chat, operation FROM assistant_items WHERE state = 'running'",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            })?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await;
    let kept = match kept {
        Ok(kept) => kept,
        Err(e) => {
            tracing::error!(error = %e.message, "changes from the Assistant are out of sight");
            return;
        }
    };
    for (id, chat, operation) in kept {
        let state = state.clone();
        tokio::spawn(async move {
            let end = match operation {
                Some(operation) => follow(&state, &operation).await,
                None => (State::Unknown, None),
            };
            settle(&state, id, &chat, end).await;
        });
    }
}

#[test]
fn changing_access_on_files_must_match_the_card() {
    use enzimos_server_protocol::AccessLevel;
    let wish = Wish {
        action: "share-change",
        name: "Photos".into(),
        operation: "smart-folder-share",
        params: json!({"users": ["ben"], "editors": ["ben"], "replaceAccess": true}),
        facts: vec![],
        access: vec![AssistantAccessChange {
            name: "ben".into(),
            now: AccessLevel::Read,
            then: AccessLevel::Write,
        }],
        level: None,
        already: None,
    };
    let mut plan = json!({
        "operation": wish.operation, "params": wish.params,
        "replacement": {"files": 1, "deletedAccounts": 0, "gains": [], "loses": []}
    });
    assert!(known(&wish, &plan).is_some());
    let mut empty = plan.clone();
    empty.as_object_mut().unwrap().remove("replacement");
    assert!(known(&wish, &empty).is_none());
    plan["replacement"]["loses"] = json!(["anna"]);
    assert!(known(&wish, &plan).is_none());
    plan["replacement"]["loses"] = json!([]);
    plan["replacement"]["gains"] = json!(["clara"]);
    assert!(known(&wish, &plan).is_none());
}
