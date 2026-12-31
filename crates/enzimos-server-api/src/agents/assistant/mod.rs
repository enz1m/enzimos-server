//! The Assistant in the dashboard: an administrator's chats, answered by a model on this server.
//! It looks with the same tools agents have. For a change it can only put up a card: [`cards`]
//! carries one out after a click by the same person, and no tool reaches that.

mod cards;
mod links;
mod talk;
mod tools;

pub(crate) use talk::Answers;

use axum::extract::{FromRequestParts, Path, Query, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use enzimos_server_protocol::{
    AssistantAllow, AssistantCardAccess, AssistantChat, AssistantChatEntry, AssistantDecline,
    AssistantEntry, AssistantItem, AssistantMessage, AssistantModel, AssistantOverview,
    AssistantProblem,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::{Admin, Client};
use crate::error::{Error, Result};
use crate::operations::Caller;
use crate::{AppState, ai};

pub(crate) const SCHEMA: &str = "
CREATE TABLE assistant_chats (
 id TEXT PRIMARY KEY,
 owner INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
 title TEXT NOT NULL,
 updated INTEGER NOT NULL
);
CREATE TABLE assistant_items (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 chat TEXT NOT NULL REFERENCES assistant_chats(id) ON DELETE CASCADE,
 at INTEGER NOT NULL,
 kind TEXT NOT NULL,
 data TEXT NOT NULL,
 state TEXT,
 operation TEXT
);
CREATE INDEX assistant_items_of_chat ON assistant_items(chat);
";

/// Who the activity list names beside the administrator.
const NAME: &str = "Assistant";
const CHATS: i64 = 50;
/// Entries of one chat, those nobody sees included.
const ENTRIES: i64 = 300;
const LONGEST: usize = 4000;
const MESSAGES_A_MINUTE: u32 = 20;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/assistant", get(overview))
        .route("/assistant/messages", post(message))
        .route("/assistant/chats/{id}", get(chat).delete(forget))
        .route("/assistant/chats/{id}/stop", post(stop))
        .route("/assistant/cards/{id}/allow", post(allow))
        .route("/assistant/cards/{id}/access", post(access))
        .route("/assistant/cards/{id}/decline", post(decline))
}

/// An administrator signed in to the dashboard, never an API key.
struct Person(Caller);

impl FromRequestParts<AppState> for Person {
    type Rejection = Error;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        if parts.headers.contains_key(header::AUTHORIZATION) {
            return Err(Error::forbidden("The Assistant is only for people."));
        }
        let Admin(signed_in) = Admin::from_request_parts(parts, state).await?;
        let Ok(Client(client)) = Client::from_request_parts(parts, state).await;
        Ok(Self(Caller {
            signed_in,
            client,
            agent: Some(NAME),
        }))
    }
}

fn missing() -> Error {
    Error::new(StatusCode::NOT_FOUND, "not-found", "There is no such chat.")
}

/// Something that was said or done in a chat, as it is kept.
#[derive(Clone)]
struct Item {
    id: i64,
    at: i64,
    kind: String,
    data: Value,
    state: Option<String>,
}

fn items(conn: &Connection, chat: &str) -> Result<Vec<Item>> {
    read(
        conn,
        "SELECT id, at, kind, data, state FROM assistant_items
         WHERE chat = ?1 AND id > ?2 ORDER BY id",
        chat,
        0,
    )
}

/// Goes on after a restart: changes are followed again, and a question whose answer was lost with
/// the service says so. Runs before anyone can ask.
pub(crate) async fn resume(state: AppState) {
    let now = state.now();
    let told = state
        .store
        .run(move |conn| {
            conn.execute(
                "INSERT INTO assistant_items (chat, at, kind, data)
                 SELECT chat, ?1, 'problem', ?2 FROM assistant_items
                 GROUP BY chat
                 HAVING max(CASE WHEN kind = 'user' THEN id END) > max(CASE WHEN kind IN
                 ('answer', 'guide', 'shares', 'card', 'problem') THEN id ELSE 0 END)",
                params![now, json!({"code": "assistant-no-answer"}).to_string()],
            )?;
            Ok(())
        })
        .await;
    if let Err(e) = told {
        tracing::error!(error = %e.message, "questions to the Assistant stay without an answer");
    }
    cards::resume(state).await;
}

/// What a page that knows the entries up to `after` still has to show. Cards and the most recent answer can still change.
fn news(conn: &Connection, chat: &str, after: i64) -> Result<Vec<Item>> {
    read(
        conn,
        "SELECT id, at, kind, json_remove(data, '$.result', '$.call'), state FROM assistant_items
         WHERE chat = ?1 AND kind IN ('user', 'answer', 'guide', 'shares', 'look', 'card', 'problem')
         AND (id > ?2 OR kind = 'card' OR (id = ?2 AND kind IN ('answer', 'problem'))) ORDER BY id",
        chat,
        after,
    )
}

fn read(conn: &Connection, sql: &str, chat: &str, after: i64) -> Result<Vec<Item>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map(params![chat, after], |r| {
        Ok(Item {
            id: r.get(0)?,
            at: r.get(1)?,
            kind: r.get(2)?,
            data: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
            state: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

async fn add(state: &AppState, chat: &str, kind: &'static str, data: Value) -> Result<()> {
    let (now, chat) = (state.now(), chat.to_owned());
    state
        .store
        .run(move |conn| put(conn, now, &chat, kind, &data, None, None).map(drop))
        .await
}

/// Drops what the tools returned before the latest question, and then the oldest entries, but
/// never a card that can still change something.
fn tidy(conn: &Connection, now: i64, chat: &str) -> Result<()> {
    conn.execute(
        "UPDATE assistant_items SET data = json_set(data, '$.result', ?2)
         WHERE chat = ?1 AND kind IN ('look', 'step') AND data ->> '$.result' <> ?2
         AND id < (SELECT max(id) FROM assistant_items WHERE chat = ?1 AND kind = 'user')",
        params![chat, "No longer kept. Look again if it matters."],
    )?;
    conn.execute(
        "DELETE FROM assistant_items WHERE chat = ?1 AND kind <> 'names'
         AND NOT (state IS 'running' OR (state IS 'waiting' AND at > ?2))
         AND id <= (SELECT id FROM assistant_items WHERE chat = ?1
                    ORDER BY id DESC LIMIT 1 OFFSET ?3)",
        params![chat, now - cards::VALID, ENTRIES],
    )?;
    Ok(())
}

/// Adds an entry unless the chat was deleted meanwhile.
fn put(
    conn: &Connection,
    now: i64,
    chat: &str,
    kind: &str,
    data: &Value,
    state: Option<&str>,
    operation: Option<&str>,
) -> Result<i64> {
    let known = conn.execute(
        "UPDATE assistant_chats SET updated = ?1 WHERE id = ?2",
        params![now, chat],
    )?;
    if known == 0 {
        return Err(missing());
    }
    // Both begin another answer.
    if matches!(kind, "user" | "event") {
        tidy(conn, now, chat)?;
    }
    conn.execute(
        "INSERT INTO assistant_items (chat, at, kind, data, state, operation)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![chat, now, kind, data.to_string(), state, operation],
    )?;
    Ok(conn.last_insert_rowid())
}

async fn overview(
    State(state): State<AppState>,
    Person(who): Person,
) -> Result<Json<AssistantOverview>> {
    let (models, default_model, problem) = match ai::chat_models(&state).await {
        Ok((models, _)) if models.is_empty() => (Vec::new(), None, Some(AssistantProblem::NoModel)),
        Ok((models, default)) => (models, default, None),
        Err(e) if e.code == "ai-disabled" => (Vec::new(), None, Some(AssistantProblem::Off)),
        Err(e) if e.code == "ai-memory-cap" => {
            (Vec::new(), None, Some(AssistantProblem::MemoryCap))
        }
        Err(_) => (Vec::new(), None, Some(AssistantProblem::Unavailable)),
    };
    let owner = who.signed_in.account.id;
    let chats = state
        .store
        .run(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT id, title, updated FROM assistant_chats WHERE owner = ?1
                 ORDER BY updated DESC, rowid DESC",
            )?;
            let rows = stmt.query_map([owner], |r| {
                Ok(AssistantChatEntry {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    updated: r.get(2)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await?;
    Ok(Json(AssistantOverview {
        problem,
        models: models
            .into_iter()
            .map(|(id, title)| AssistantModel { id, title })
            .collect(),
        default_model,
        chats,
    }))
}

/// A page from before the last update can't show guides or shares, and gets their words.
/// `knows` counts what it can show.
fn shown(item: Item, now: i64, knows: u8) -> Option<AssistantItem> {
    let text = |key: &str| item.data[key].as_str().unwrap_or_default().to_owned();
    let entry = match item.kind.as_str() {
        "user" => AssistantEntry::User { text: text("text") },
        "answer" => AssistantEntry::Answer {
            text: text("text"),
            links: serde_json::from_value(item.data["links"].clone()).unwrap_or_default(),
        },
        "guide" if knows < 1 => AssistantEntry::Answer {
            text: format!("{}\n\n{}", text("title"), text("text")),
            links: Vec::new(),
        },
        "guide" => AssistantEntry::Guide {
            section: text("section"),
            title: text("title"),
            text: text("text"),
            links: serde_json::from_value(item.data["links"].clone()).unwrap_or_default(),
        },
        "shares" if knows < 2 => AssistantEntry::Answer {
            text: text("text"),
            links: Vec::new(),
        },
        "shares" => AssistantEntry::Shares {
            shares: serde_json::from_value(item.data["shares"].clone()).unwrap_or_default(),
            incomplete: item.data["incomplete"] == true,
        },
        "look" => AssistantEntry::Look {
            tool: text("tool"),
            about: item.data["about"].as_str().map(str::to_owned),
        },
        "card" => AssistantEntry::Card {
            card: cards::shown(&item, now)?,
        },
        "problem" => AssistantEntry::Problem {
            code: text("code"),
            names: serde_json::from_value(item.data["names"].clone()).unwrap_or_default(),
        },
        _ => return None,
    };
    Some(AssistantItem {
        id: item.id,
        at: item.at,
        entry,
    })
}

#[derive(serde::Deserialize)]
struct Known {
    #[serde(default)]
    after: i64,
    #[serde(default)]
    guides: u8,
}

async fn chat(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<String>,
    Query(known): Query<Known>,
) -> Result<Json<AssistantChat>> {
    let owner = who.signed_in.account.id;
    // Asked first: an answer that ends meanwhile is then shown twice for a moment, never not at all.
    let (begun, partial, checking) = state.assistant.partial(owner, &id);
    let (now, after) = (state.now(), known.after);
    let (id, title, items) = state
        .store
        .run(move |conn| {
            let title: String = conn
                .query_row(
                    "SELECT title FROM assistant_chats WHERE id = ?1 AND owner = ?2",
                    params![id, owner],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or_else(missing)?;
            let items = news(conn, &id, after)?;
            Ok((id, title, items))
        })
        .await?;
    Ok(Json(AssistantChat {
        id,
        title,
        items: items
            .into_iter()
            .filter_map(|item| shown(item, now, known.guides))
            .collect(),
        // An answer that began since may belong to a change these entries show as ended.
        running: partial.is_some() || state.assistant.begun() != begun,
        checking,
        partial: partial.unwrap_or_default(),
    }))
}

async fn message(
    State(state): State<AppState>,
    Person(who): Person,
    Json(req): Json<AssistantMessage>,
) -> Result<Json<Value>> {
    let text = req.text.trim().to_owned();
    if text.is_empty() || text.chars().count() > LONGEST {
        return Err(Error::bad_request(
            "request-invalid",
            "Write something shorter.",
        ));
    }
    let owner = who.signed_in.account.id;
    let now = state.now();
    state
        .access_limits
        .check(format!("assistant:{owner}"), now, MESSAGES_A_MINUTE)?;
    let (models, default) = ai::chat_models(&state).await?;
    let model = req
        .model
        .filter(|id| models.iter().any(|(known, _)| known == id))
        .or(default)
        .ok_or_else(|| {
            Error::new(
                StatusCode::CONFLICT,
                "assistant-no-model",
                "This server has no AI model yet.",
            )
        })?;
    let place = state.assistant.take(owner)?;
    let (chosen, look_only) = (model.clone(), req.look_only);
    let title: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(60)
        .collect();
    let chat = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            let id = match req.chat {
                Some(id) => {
                    let known: Option<i64> = tx
                        .query_row(
                            "SELECT 1 FROM assistant_chats WHERE id = ?1 AND owner = ?2",
                            params![id, owner],
                            |r| r.get(0),
                        )
                        .optional()?;
                    known.map(|_| id).ok_or_else(missing)?
                }
                None => {
                    let id = data_encoding::HEXLOWER.encode(&crate::random::bytes::<16>());
                    tx.execute(
                        "INSERT INTO assistant_chats (id, owner, title, updated)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![id, owner, title, now],
                    )?;
                    // A chat with a change under way stays until that is over.
                    tx.execute(
                        "DELETE FROM assistant_chats WHERE owner = ?1 AND id NOT IN
                         (SELECT id FROM assistant_chats WHERE owner = ?1
                          ORDER BY updated DESC, rowid DESC LIMIT ?2)
                         AND id NOT IN (SELECT chat FROM assistant_items WHERE state = 'running')",
                        params![owner, CHATS],
                    )?;
                    id
                }
            };
            let said = json!({"text": text, "model": chosen, "lookOnly": look_only});
            put(&tx, now, &id, "user", &said, None, None)?;
            tx.commit()?;
            Ok(id)
        })
        .await?;
    talk::begin(
        &state,
        place,
        who,
        talk::Turn {
            chat: chat.clone(),
            model,
            look_only,
        },
    );
    Ok(Json(json!({"chat": chat})))
}

/// Whose chat it is decides, also for an administrator.
async fn forget(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let owner = who.signed_in.account.id;
    state.assistant.stop(owner, &id);
    state
        .store
        .run(move |conn| {
            let gone = conn.execute(
                "DELETE FROM assistant_chats WHERE id = ?1 AND owner = ?2
                 AND id NOT IN (SELECT chat FROM assistant_items WHERE state = 'running')",
                params![id, owner],
            )?;
            if gone == 0 {
                return Err(Error::new(
                    StatusCode::CONFLICT,
                    "busy",
                    "A change from this chat is still under way.",
                ));
            }
            Ok(())
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    if let Some(partial) = state.assistant.stop(who.signed_in.account.id, &id) {
        if !partial.trim().is_empty() {
            add(&state, &id, "answer", json!({"text": partial.trim()})).await?;
        }
        add(&state, &id, "problem", json!({"code": "stopped"})).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn allow(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<i64>,
    Json(req): Json<AssistantAllow>,
) -> Result<StatusCode> {
    cards::allow(&state, who, id, req).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn access(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<i64>,
    Json(req): Json<AssistantCardAccess>,
) -> Result<StatusCode> {
    cards::choose(&state, who, id, req.level).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decline(
    State(state): State<AppState>,
    Person(who): Person,
    Path(id): Path<i64>,
    Json(req): Json<AssistantDecline>,
) -> Result<StatusCode> {
    cards::decline(&state, who, id, req).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_long_chat_stays_small_and_keeps_its_open_cards() {
        let store = crate::store::Store::in_memory().unwrap();
        let test = |conn: &mut Connection| {
            conn.execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO assistant_chats VALUES ('c', 1, 'Chat', 0);",
            )?;
            let add = |kind, data, state| put(conn, 1000, "c", kind, &data, state, None);
            let say = || json!({"text": "hi"});
            add("names", say(), None)?;
            let waits = add("card", say(), Some("waiting"))?;
            let runs = add("card", say(), Some("running"))?;
            let done = add("card", say(), Some("done"))?;
            for _ in 0..ENTRIES {
                add("user", say(), None)?;
                add(
                    "look",
                    json!({"tool": "get_apps", "result": "secret"}),
                    None,
                )?;
            }
            let all = items(conn, "c")?;
            assert!(all.len() as i64 <= ENTRIES + 5, "{}", all.len());
            assert_eq!(
                (all[0].kind.as_str(), all[1].id, all[2].id),
                ("names", waits, runs)
            );
            assert!(all.iter().all(|item| item.id != done));
            let whole = all.iter().filter(|item| item.data["result"] == "secret");
            assert_eq!(whole.count(), 2);
            let newest = all.last().unwrap().id;
            let news = news(conn, "c", newest - 1)?;
            let ids: Vec<_> = news.iter().map(|item| item.id).collect();
            assert_eq!(ids, [waits, runs, newest]);
            assert!(news[2].data["result"].is_null());
            Ok(())
        };
        store.run(test).await.unwrap();
    }
}
