//! A new password for an administrator who forgot it. Only the menu on the
//! server's own screen can ask for a one-time password. Signing in with it
//! leads to choosing an own one. Nothing changes before that, so the old
//! password works until then. Everything here ends with the process.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, header};
use axum::response::{IntoResponse, Response};
use enzimos_server_protocol::{LoginResponse, NewPasswordRequest, NotificationLevel, Role};
use enzimos_server_system::way_back::{Administrator, LIMIT, Reply, Request, SECONDS, UNIT};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};

use super::{Client, audit, end_sessions, format_session_client, password, sha256, start_session};
use crate::error::{Error, Result};
use crate::store::{self, AccountRow};
use crate::{AppState, random};

/// Time to choose an own password after signing in with the one-time one.
const CHOOSING_SECONDS: i64 = 15 * 60;
/// No letters or digits that look alike. 32 of them, so that a random byte
/// picks each one equally often.
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// The one way back that can be open at a time.
pub(crate) struct WayBack {
    account: i64,
    /// Of the one-time password, or of the token once that was used.
    digest: [u8; 32],
    used: bool,
    until: i64,
    two_step_off: bool,
    /// Of the stored password. Somebody changing it meanwhile ends this.
    password: [u8; 32],
}

fn digest(typed: &str) -> [u8; 32] {
    let typed = typed.chars().filter(char::is_ascii_alphanumeric);
    sha256(typed.collect::<String>().to_ascii_uppercase().as_bytes())
}

fn allowed(account: &AccountRow) -> bool {
    account.role == Role::Admin && !account.disabled
}

/// Uses up the one-time password if `typed` is it. Returns whether two-step
/// sign-in goes off with it.
pub(super) fn redeem(state: &AppState, account: &AccountRow, typed: &str) -> Option<bool> {
    let now = state.now();
    let typed = digest(typed);
    let mut open = state.way_back.lock().expect("way back lock");
    open.take_if(|w| {
        !w.used
            && w.account == account.id
            && now < w.until
            && allowed(account)
            && w.password == sha256(account.password_hash.as_bytes())
            && bool::from(w.digest.ct_eq(&typed))
    })
    .map(|w| w.two_step_off)
}

/// The answer to a sign-in with the one-time password.
pub(super) fn choose(state: &AppState, account: &AccountRow, two_step_off: bool) -> Response {
    let token = random::token();
    *state.way_back.lock().expect("way back lock") = Some(WayBack {
        account: account.id,
        digest: sha256(token.as_bytes()),
        used: true,
        until: state.now() + CHOOSING_SECONDS,
        two_step_off,
        password: sha256(account.password_hash.as_bytes()),
    });
    Json(LoginResponse::NewPassword {
        pending_token: token,
    })
    .into_response()
}

pub(super) fn expired() -> Error {
    let message = "start signing in again";
    Error::new(
        axum::http::StatusCode::UNAUTHORIZED,
        "sign-in-expired",
        message,
    )
}

pub(super) async fn finish(
    State(state): State<AppState>,
    Client(client): Client,
    headers: HeaderMap,
    Json(req): Json<NewPasswordRequest>,
) -> Result<Response> {
    // Before the token is used up, so that a short password can be corrected.
    password::check_new(&req.new_password)?;
    let (token, now) = (sha256(req.pending_token.as_bytes()), state.now());
    let open = {
        let mut open = state.way_back.lock().expect("way back lock");
        open.take_if(|w| w.used && now < w.until && bool::from(w.digest.ct_eq(&token)))
    }
    .ok_or_else(expired)?;
    let hash = state.hasher.hash(req.new_password).await?;
    let two_step_off = open.two_step_off;
    let changed = state
        .store
        .run(move |conn| {
            let tx = conn.transaction()?;
            let Some(account) = store::account_by_id(&tx, open.account)?
                .filter(|a| allowed(a) && sha256(a.password_hash.as_bytes()) == open.password)
            else {
                return Ok(None);
            };
            store::set_password(&tx, account.id, &hash)?;
            if two_step_off {
                store::clear_totp(&tx, account.id)?;
            }
            crate::agents::end_access(&tx, account.id)?;
            let sessions = store::delete_other_sessions(&tx, account.id, &[0; 32])?;
            let account = store::account_by_id(&tx, account.id)?;
            tx.commit()?;
            Ok(account.map(|a| (a, sessions)))
        })
        .await?;
    let (account, sessions) = changed.ok_or_else(expired)?;
    end_sessions(&state, &sessions).await;
    let name = Some(account.name.clone());
    audit(
        &state,
        name,
        "password-change-console",
        client.clone(),
        "ok",
    )
    .await;
    let mut body = format!(
        "{} chose a new password with the one-time password from the server's own screen.",
        account.name
    );
    if two_step_off {
        body += " Two-step sign-in is off for this account.";
    }
    body += " Devices and API keys stay connected. Remove those you don't know.";
    tell(&state, "An administrator has a new password", body).await;
    let agent = headers.get(header::USER_AGENT);
    let label = format_session_client(&client, agent.and_then(|v| v.to_str().ok()));
    start_session(&state, account, label).await
}

async fn tell(state: &AppState, title: &str, body: String) {
    let level = NotificationLevel::Warning;
    let sent = crate::dashboard::notify_about(state, "security", level, title.into(), body).await;
    if let Err(e) = sent {
        tracing::warn!(
            code = e.code,
            "administrators not told about a new password"
        );
    }
}

async fn answer(state: &AppState, request: Request) -> Result<Reply> {
    let accounts = state.store.run(|conn| store::accounts(conn)).await?;
    let mut administrators = accounts.into_iter().filter(allowed);
    let (name, two_step_off) = match request {
        Request::Administrators => {
            let list = administrators.map(|a| Administrator {
                two_step: a.totp_secret.is_some(),
                name: a.name,
            });
            return Ok(Reply::Administrators {
                list: list.collect(),
            });
        }
        Request::NewPassword { name, two_step_off } => (name, two_step_off),
    };
    let Some(account) = administrators.find(|a| a.name == name) else {
        return Ok(Reply::Refused);
    };
    let secret = random::bytes::<12>().map(|b| ALPHABET[usize::from(b) % ALPHABET.len()] as char);
    // A sign-in halfway through with the one before ends too.
    let waiting = |_: &String, (.., way_back): &mut (_, _, _, _, bool)| !*way_back;
    state.pending.lock().expect("pending lock").retain(waiting);
    let groups: Vec<String> = secret.chunks(4).map(|c| c.iter().collect()).collect();
    let secret = groups.join("-");
    *state.way_back.lock().expect("way back lock") = Some(WayBack {
        account: account.id,
        digest: digest(&secret),
        used: false,
        until: state.now() + SECONDS,
        two_step_off,
        password: sha256(account.password_hash.as_bytes()),
    });
    let client = "console".to_owned();
    audit(state, Some(name.clone()), "one-time-password", client, "ok").await;
    let body = format!(
        "Somebody at the server's own screen made a one-time password for {name}. It works once, for 30 minutes. If you don't know about this, check who can reach the server."
    );
    tell(state, "A one-time password was made", body).await;
    Ok(Reply::NewPassword {
        password: secret,
        address: format!("https://{}.local", state.name()),
    })
}

/// Whether the other end is the menu on the server's own screen. Root alone
/// is not enough: a script or a container can be root too.
fn is_menu(stream: &UnixStream) -> bool {
    let Ok(peer) = stream.peer_cred() else {
        return false;
    };
    let cgroup = peer
        .pid()
        .and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok());
    peer.uid() == 0 && cgroup.is_some_and(|c| c.trim() == format!("0::/system.slice/{UNIT}"))
}

async fn serve(state: AppState, mut stream: UnixStream) -> std::io::Result<()> {
    let (read, mut write) = stream.split();
    let mut line = String::new();
    BufReader::new(read.take(LIMIT))
        .read_line(&mut line)
        .await?;
    let reply = match serde_json::from_str(&line) {
        Ok(request) => answer(&state, request).await.unwrap_or(Reply::Refused),
        Err(_) => Reply::Refused,
    };
    let mut line = serde_json::to_vec(&reply)?;
    line.push(b'\n');
    write.write_all(&line).await
}

/// Listens for the menu. Without the folder, which only an installed server
/// has, there is no such way back.
pub fn listen(state: AppState, socket: &Path) {
    if !socket.parent().is_some_and(Path::is_dir) {
        return;
    }
    let _ = std::fs::remove_file(socket);
    let listener = UnixListener::bind(socket).and_then(|listener| {
        // The folder gives it root's group.
        std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660))?;
        Ok(listener)
    });
    let listener = match listener {
        Ok(listener) => listener,
        Err(e) => {
            tracing::error!(%e, "the menu on the server's screen can't make new passwords");
            return;
        }
    };
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            if is_menu(&stream) {
                let work = serve(state.clone(), stream);
                let _ = tokio::time::timeout(Duration::from_secs(10), work).await;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request as Http;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    async fn post(state: &AppState, path: &str, body: Value) -> Value {
        let request = Http::post(format!("/api/v1{path}"))
            .header(header::HOST, "tower.local")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = crate::router(state.clone()).oneshot(request).await.unwrap();
        let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("{path}: {}", String::from_utf8_lossy(&bytes)))
    }

    async fn sign_in(state: &AppState, password: &str) -> Value {
        let body = json!({"name": "anna", "password": password});
        post(state, "/auth/login", body).await
    }

    async fn make(state: &AppState, two_step_off: bool) -> String {
        let name = "anna".into();
        let request = Request::NewPassword { name, two_step_off };
        match answer(state, request).await.unwrap() {
            Reply::NewPassword { password, .. } => password,
            _ => panic!("refused"),
        }
    }

    #[tokio::test]
    async fn a_one_time_password_leads_to_an_own_one_once() {
        let (state, time) = AppState::for_tests(None);
        let state = state.with_identity("tower", "tower.local", 443);
        let (old, new) = ("the old password", "a new long password");
        let setup = json!({"setupToken": "test-setup-code", "name": "anna", "password": old});
        post(&state, "/setup", setup).await;
        let run = |conn: &mut rusqlite::Connection| {
            store::set_totp_pending(conn, 1, Some(&[7; 20]))?;
            store::enable_totp(conn, 1, 0, &[])
        };
        state.store.run(run).await.unwrap();

        // Only the newest works, and only for its time.
        let first = make(&state, true).await;
        let second = make(&state, false).await;
        assert_eq!(sign_in(&state, &first).await["code"], "wrong-credentials");
        assert_eq!(sign_in(&state, &second).await["status"], "totpRequired");
        let late = make(&state, true).await;
        time.fetch_add(SECONDS, std::sync::atomic::Ordering::SeqCst);
        assert_eq!(sign_in(&state, &late).await["code"], "wrong-credentials");

        let typed = make(&state, true).await.to_lowercase().replace('-', " ");
        let chosen = sign_in(&state, &typed).await;
        assert_eq!(chosen["status"], "newPassword");
        assert_eq!(sign_in(&state, &typed).await["code"], "wrong-credentials");
        assert_eq!(sign_in(&state, old).await["status"], "totpRequired");
        let own = |password: &str| json!({"pendingToken": chosen["pendingToken"], "newPassword": password});
        let path = "/auth/login/new-password";
        assert_eq!(
            post(&state, path, own("short")).await["code"],
            "password-too-short"
        );
        assert_eq!(post(&state, path, own(new)).await["status"], "signedIn");
        assert_eq!(
            post(&state, path, own(new)).await["code"],
            "sign-in-expired"
        );
        assert_eq!(sign_in(&state, old).await["code"], "wrong-credentials");
        assert_eq!(sign_in(&state, new).await["status"], "signedIn");
    }
}
