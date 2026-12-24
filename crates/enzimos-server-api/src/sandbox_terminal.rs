//! The terminal of a sandbox: from the browser's WebSocket to the pseudo
//! terminal that `dev.enzim.Sandboxes1` opens. What comes out of it is
//! hostile, so it goes to the browser as bytes and nowhere else.

use std::io::Read;
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use enzimos_server_protocol::ConsoleTicket;
use rustix::termios::{Winsize, tcsetwinsize};
use serde::Deserialize;
use tokio::io::{Interest, unix::AsyncFd};

use crate::AppState;
use crate::auth::{Admin, Client, audit};
use crate::error::{Error, Result};
use crate::sandboxes::{SandboxesProxy, failure, service};
use crate::vms::{
    CONSOLE_RECHECK, console_stream, issue, redeem, same_origin, session_allows_console,
    write_console,
};

const MESSAGE: usize = 64 * 1024;
/// With more on the way to the screen, the sandbox has to wait.
const UNDRAWN: usize = 256 * 1024;
/// The closing code that comes with the code of an error.
const REFUSED: u16 = 4000;
/// How often typing counts as use of the sandbox.
const TOUCH: Duration = Duration::from_secs(10);

/// What the page sends beside the typed bytes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
enum Note {
    Size(u16, u16),
    /// So many bytes are on the screen now.
    Drawn(usize),
    /// Somebody pressed a key. The automatic answers of a terminal are typed
    /// bytes too, but don't keep a sandbox running.
    Typed,
}

#[derive(Deserialize)]
pub struct Opening {
    ticket: String,
    rows: u16,
    columns: u16,
}

fn size(rows: u16, columns: u16) -> Winsize {
    Winsize {
        ws_row: rows.clamp(2, 200),
        ws_col: columns.clamp(10, 500),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

pub async fn ticket(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    Client(client): Client,
    UrlPath(id): UrlPath<String>,
) -> Json<ConsoleTicket> {
    let ticket = issue(format!("sandbox:{id}"), signed_in.token_hash);
    let name = Some(signed_in.account.name);
    audit(&state, name, "sandbox-terminal", client, "ok").await;
    Json(ConsoleTicket { ticket })
}

pub async fn open(
    State(state): State<AppState>,
    Admin(signed_in): Admin,
    UrlPath(id): UrlPath<String>,
    Query(opening): Query<Opening>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response> {
    if !same_origin(&headers) {
        return Err(Error::forbidden("cross-origin request refused"));
    }
    let session = signed_in.token_hash;
    if !redeem(&opening.ticket, &format!("sandbox:{id}"), &session) {
        return Err(Error::forbidden("the terminal ticket is not valid"));
    }
    let service = service().await?;
    let size = size(opening.rows, opening.columns);
    let opened = service.open_terminal(&id, size.ws_row, size.ws_col).await;
    let opened = opened
        .map_err(failure)
        .and_then(|fd| console_stream(fd.into()));
    Ok(upgrade
        .protocols(["binary"])
        .max_frame_size(MESSAGE)
        .max_message_size(MESSAGE)
        .on_upgrade(move |mut socket| async move {
            // A page can't read the answer to a WebSocket that is refused.
            let reason = match opened {
                Ok(stream) => {
                    relay(&mut socket, stream, &service, &id, &state, session).await;
                    None
                }
                Err(e) => Some(CloseFrame {
                    code: REFUSED,
                    reason: e.code.to_string().into(),
                }),
            };
            let close = socket.send(Message::Close(reason));
            let _ = tokio::time::timeout(CONSOLE_RECHECK, close).await;
        })
        .into_response())
}

/// Copies both ways until either side closes or the session ends. Dropping
/// `stream` ends the terminal in the sandbox.
async fn relay(
    socket: &mut WebSocket,
    stream: AsyncFd<std::fs::File>,
    service: &SandboxesProxy<'_>,
    id: &str,
    state: &AppState,
    session: [u8; 32],
) {
    let mut buffer = vec![0u8; MESSAGE];
    let mut undrawn = 0;
    let mut touched = Instant::now();
    let mut recheck = tokio::time::interval(CONSOLE_RECHECK);
    recheck.tick().await;
    loop {
        tokio::select! {
            _ = recheck.tick() => {
                if !session_allows_console(state, session).await {
                    return;
                }
            }
            read = stream.async_io(Interest::READABLE, |mut file| file.read(&mut buffer)),
                if undrawn < UNDRAWN =>
            {
                let Ok(n @ 1..) = read else { return };
                undrawn += n;
                let send = socket.send(Message::Binary(buffer[..n].to_vec().into()));
                if !matches!(tokio::time::timeout(CONSOLE_RECHECK, send).await, Ok(Ok(()))) {
                    return;
                }
            }
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(typed))) => {
                    let write = write_console(&stream, &typed);
                    if !matches!(tokio::time::timeout(CONSOLE_RECHECK, write).await, Ok(Ok(()))) {
                        return;
                    }
                }
                Some(Ok(Message::Text(note))) => match serde_json::from_str(&note) {
                    Ok(Note::Size(rows, columns)) => {
                        let _ = tcsetwinsize(stream.get_ref(), size(rows, columns));
                    }
                    Ok(Note::Drawn(n)) => undrawn = undrawn.saturating_sub(n),
                    Ok(Note::Typed) if touched.elapsed() >= TOUCH => {
                        touched = Instant::now();
                        let touch = service.touch(id);
                        let _ = tokio::time::timeout(CONSOLE_RECHECK, touch).await;
                    }
                    Ok(Note::Typed) => {}
                    Err(_) => return,
                },
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => return,
            },
        }
    }
}
