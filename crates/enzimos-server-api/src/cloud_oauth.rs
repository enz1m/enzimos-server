//! OAuth 2.0 device-code and PKCE browser authorization for consumer cloud
//! backup providers (Google Drive, OneDrive, Dropbox). Raw tokens stay in
//! server memory until sealed into the cloud backup plan.
use data_encoding::BASE64URL_NOPAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Mutex, time::Duration};

use crate::error::{Error, Result};

#[derive(Clone)]
struct PendingSession {
    provider: String,
    flow: String,
    client_id: String,
    client_secret: String,
    device_code: String,
    pkce_verifier: String,
    token_url: String,
    expires_at: i64,
}

#[derive(Clone)]
pub(crate) struct AuthorizedToken {
    pub provider: String,
    pub client_id: String,
    pub client_secret: String,
    pub token_json: String,
    pub drive_id: String,
    pub drive_type: String,
    expires_at: i64,
}

#[derive(Default)]
pub(crate) struct OAuthStore {
    sessions: Mutex<HashMap<String, PendingSession>>,
    tokens: Mutex<HashMap<String, AuthorizedToken>>,
}

#[derive(Clone)]
struct ProviderEndpoints {
    device_url: Option<&'static str>,
    auth_url: &'static str,
    token_url: &'static str,
    scope: &'static str,
}

fn endpoints(provider: &str) -> Option<ProviderEndpoints> {
    match provider {
        "gdrive" => Some(ProviderEndpoints {
            device_url: Some("https://oauth2.googleapis.com/device/code"),
            auth_url: "https://accounts.google.com/o/oauth2/v2/auth",
            token_url: "https://oauth2.googleapis.com/token",
            scope: "https://www.googleapis.com/auth/drive.file",
        }),
        "onedrive" => Some(ProviderEndpoints {
            device_url: Some("https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode"),
            auth_url: "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize",
            token_url: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token",
            scope: "Files.ReadWrite offline_access",
        }),
        "dropbox" => Some(ProviderEndpoints {
            device_url: None,
            auth_url: "https://www.dropbox.com/oauth2/authorize",
            token_url: "https://api.dropboxapi.com/oauth2/token",
            scope: "",
        }),
        _ => None,
    }
}

fn invalid() -> Error {
    Error::bad_request(
        "request-invalid",
        "Check the OAuth provider and client settings.",
    )
}

fn clean_field(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(char::is_control)
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build()
        .into()
}

fn pkce_pair() -> (String, String) {
    let verifier = BASE64URL_NOPAD.encode(&crate::random::bytes::<32>());
    let challenge = BASE64URL_NOPAD.encode(&Sha256::digest(verifier.as_bytes()));
    (verifier, challenge)
}

pub(crate) fn format_rclone_token(raw: &Value, now: i64) -> Option<String> {
    let access_token = raw["access_token"].as_str().filter(|s| !s.is_empty())?;
    let token_type = raw["token_type"].as_str().unwrap_or("Bearer");
    let refresh_token = raw["refresh_token"].as_str().unwrap_or_default();
    let expires_in = raw["expires_in"]
        .as_i64()
        .unwrap_or(3600)
        .clamp(60, 86400 * 30);
    let expiry = time::OffsetDateTime::from_unix_timestamp(now + expires_in)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()?;
    let mut obj = json!({
        "access_token": access_token,
        "token_type": token_type,
        "expiry": expiry,
    });
    if !refresh_token.is_empty() {
        obj["refresh_token"] = json!(refresh_token);
    }
    let encoded = serde_json::to_string(&obj).ok()?;
    (!encoded.contains(['\n', '\r', '\0'])).then_some(encoded)
}

fn fetch_onedrive_drive(graph_url: &str, access_token: &str) -> Result<(String, String)> {
    let mut resp = http_agent()
        .get(graph_url)
        .header("Authorization", &format!("Bearer {access_token}"))
        .call()
        .map_err(|_| {
            Error::bad_request("oauth-failed", "Could not look up OneDrive drive details.")
        })?;
    if !resp.status().is_success() {
        return Err(Error::bad_request(
            "oauth-failed",
            "Could not look up OneDrive drive details.",
        ));
    }
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(64 * 1024)
        .read_to_vec()
        .map_err(|_| {
            Error::bad_request("oauth-failed", "Could not read OneDrive drive details.")
        })?;
    let body: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::bad_request("oauth-failed", "Invalid OneDrive drive response."))?;
    let drive_id = body["id"]
        .as_str()
        .filter(|s| clean_field(s, 256))
        .ok_or_else(|| Error::bad_request("oauth-failed", "OneDrive response missing drive id."))?
        .to_owned();
    let drive_type = body["driveType"]
        .as_str()
        .filter(|s| clean_field(s, 64))
        .ok_or_else(|| Error::bad_request("oauth-failed", "OneDrive response missing drive type."))?
        .to_owned();
    Ok((drive_id, drive_type))
}

impl OAuthStore {
    fn prune(&self, now: i64) {
        self.sessions
            .lock()
            .unwrap()
            .retain(|_, s| s.expires_at > now);
        self.tokens
            .lock()
            .unwrap()
            .retain(|_, t| t.expires_at > now);
    }

    pub(crate) async fn start(
        &self,
        provider: &str,
        client_id: &str,
        client_secret: &str,
        prefer_code: bool,
        now: i64,
    ) -> Result<Value> {
        let ep = endpoints(provider).ok_or_else(invalid)?;
        self.start_with(provider, client_id, client_secret, prefer_code, ep, now)
            .await
    }

    async fn start_with(
        &self,
        provider: &str,
        client_id: &str,
        client_secret: &str,
        prefer_code: bool,
        ep: ProviderEndpoints,
        now: i64,
    ) -> Result<Value> {
        if !clean_field(client_id, 512)
            || (!client_secret.is_empty() && !clean_field(client_secret, 512))
        {
            return Err(invalid());
        }
        self.prune(now);
        let session_id = crate::random::token();

        if !prefer_code && let Some(device_url) = ep.device_url {
            let cid = client_id.to_owned();
            let scope = ep.scope.to_owned();
            let url = device_url.to_owned();
            let body: Value = tokio::task::spawn_blocking(move || {
                let mut resp = http_agent()
                    .post(&url)
                    .send_form([("client_id", cid.as_str()), ("scope", scope.as_str())])
                    .map_err(|_| {
                        Error::bad_request("oauth-failed", "Could not start authorization.")
                    })?;
                let bytes = resp
                    .body_mut()
                    .with_config()
                    .limit(64 * 1024)
                    .read_to_vec()
                    .map_err(|_| {
                        Error::bad_request("oauth-failed", "Could not read authorization response.")
                    })?;
                serde_json::from_slice(&bytes).map_err(|_| {
                    Error::bad_request("oauth-failed", "Invalid authorization response.")
                })
            })
            .await
            .map_err(Error::internal)??;

            let device_code = body["device_code"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::bad_request("oauth-failed", "Provider did not issue a device code.")
                })?;
            let user_code = body["user_code"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::bad_request("oauth-failed", "Provider did not issue a user code.")
                })?;
            let auth_url = body["verification_url"]
                .as_str()
                .or_else(|| body["verification_uri"].as_str())
                .filter(|s| s.starts_with("https://"))
                .ok_or_else(|| {
                    Error::bad_request(
                        "oauth-failed",
                        "Provider did not return an HTTPS verification URL.",
                    )
                })?;
            let expires_in = body["expires_in"].as_i64().unwrap_or(900).clamp(60, 1800);
            let interval = body["interval"].as_u64().unwrap_or(5).clamp(2, 30);

            let mut sessions = self.sessions.lock().unwrap();
            if sessions.len() >= 16 {
                sessions.clear();
            }
            sessions.insert(
                session_id.clone(),
                PendingSession {
                    provider: provider.to_owned(),
                    flow: "device".into(),
                    client_id: client_id.to_owned(),
                    client_secret: client_secret.to_owned(),
                    device_code: device_code.to_owned(),
                    pkce_verifier: String::new(),
                    token_url: ep.token_url.to_owned(),
                    expires_at: now + expires_in,
                },
            );
            return Ok(json!({
                "sessionId": session_id,
                "flow": "device",
                "authUrl": auth_url,
                "userCode": user_code,
                "interval": interval,
                "expiresIn": expires_in,
            }));
        }

        // PKCE browser authorization code flow (Dropbox and optional Google/OneDrive fallback).
        let (verifier, challenge) = pkce_pair();
        let mut url = url::Url::parse(ep.auth_url).map_err(Error::internal)?;
        {
            let mut q = url.query_pairs_mut();
            q.append_pair("client_id", client_id);
            q.append_pair("response_type", "code");
            q.append_pair("code_challenge", &challenge);
            q.append_pair("code_challenge_method", "S256");
            if provider == "dropbox" {
                q.append_pair("token_access_type", "offline");
            } else if !ep.scope.is_empty() {
                q.append_pair("scope", ep.scope);
                if provider == "gdrive" {
                    q.append_pair("access_type", "offline");
                    q.append_pair("prompt", "consent");
                }
            }
        }
        let mut sessions = self.sessions.lock().unwrap();
        if sessions.len() >= 16 {
            sessions.clear();
        }
        sessions.insert(
            session_id.clone(),
            PendingSession {
                provider: provider.to_owned(),
                flow: "code".into(),
                client_id: client_id.to_owned(),
                client_secret: client_secret.to_owned(),
                device_code: String::new(),
                pkce_verifier: verifier,
                token_url: ep.token_url.to_owned(),
                expires_at: now + 900,
            },
        );
        Ok(json!({
            "sessionId": session_id,
            "flow": "code",
            "authUrl": url.to_string(),
            "expiresIn": 900,
        }))
    }

    pub(crate) async fn complete(
        &self,
        session_id: &str,
        code: Option<&str>,
        now: i64,
    ) -> Result<Value> {
        self.prune(now);
        let session = self
            .sessions
            .lock()
            .unwrap()
            .get(session_id)
            .cloned()
            .ok_or_else(|| {
                Error::bad_request(
                    "oauth-expired",
                    "Authorization session expired. Start again.",
                )
            })?;
        let auth_code = code.map(str::trim).unwrap_or_default().to_owned();
        if session.flow == "code" && !clean_field(&auth_code, 512) {
            return Err(invalid());
        }
        let s = session.clone();
        let body: Value = tokio::task::spawn_blocking(move || {
            let mut form: Vec<(&str, String)> = vec![("client_id", s.client_id.clone())];
            if !s.client_secret.is_empty() {
                form.push(("client_secret", s.client_secret.clone()));
            }
            if s.flow == "device" {
                form.push((
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:device_code".into(),
                ));
                form.push(("device_code", s.device_code.clone()));
            } else {
                form.push(("grant_type", "authorization_code".into()));
                form.push(("code", auth_code));
                form.push(("code_verifier", s.pkce_verifier.clone()));
            }
            let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
            let mut resp = http_agent()
                .post(&s.token_url)
                .send_form(pairs)
                .map_err(|_| {
                    Error::bad_request("oauth-failed", "Could not exchange authorization token.")
                })?;
            let bytes = resp
                .body_mut()
                .with_config()
                .limit(64 * 1024)
                .read_to_vec()
                .map_err(|_| {
                    Error::bad_request("oauth-failed", "Could not read token response.")
                })?;
            serde_json::from_slice(&bytes)
                .map_err(|_| Error::bad_request("oauth-failed", "Invalid token response."))
        })
        .await
        .map_err(Error::internal)??;

        if let Some(err) = body["error"].as_str() {
            if matches!(err, "authorization_pending" | "slow_down") {
                return Ok(json!({ "status": "pending" }));
            }
            self.sessions.lock().unwrap().remove(session_id);
            return Err(Error::bad_request(
                "oauth-denied",
                "Authorization was declined or expired. Start again.",
            ));
        }

        let token_json = format_rclone_token(&body, now).ok_or_else(|| {
            Error::bad_request("oauth-failed", "Provider did not return an access token.")
        })?;
        let (drive_id, drive_type) = if session.provider == "onedrive" {
            let access_token = body["access_token"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::bad_request("oauth-failed", "Provider did not return an access token.")
                })?
                .to_owned();
            tokio::task::spawn_blocking(move || {
                fetch_onedrive_drive("https://graph.microsoft.com/v1.0/me/drive", &access_token)
            })
            .await
            .map_err(Error::internal)??
        } else {
            (String::new(), String::new())
        };
        self.sessions.lock().unwrap().remove(session_id);
        let token_id = crate::random::token();
        let mut tokens = self.tokens.lock().unwrap();
        if tokens.len() >= 16 {
            tokens.clear();
        }
        tokens.insert(
            token_id.clone(),
            AuthorizedToken {
                provider: session.provider,
                client_id: session.client_id,
                client_secret: session.client_secret,
                token_json,
                drive_id,
                drive_type,
                expires_at: now + 900,
            },
        );
        Ok(json!({ "status": "authorized", "tokenId": token_id }))
    }

    pub(crate) fn take_token(
        &self,
        token_id: &str,
        provider: &str,
        now: i64,
    ) -> Option<AuthorizedToken> {
        self.prune(now);
        let mut tokens = self.tokens.lock().unwrap();
        let matches = tokens
            .get(token_id)
            .is_some_and(|t| t.provider == provider && t.expires_at > now);
        if matches {
            tokens.remove(token_id)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_rclone_token_json_cleanly() {
        let raw = json!({
            "access_token": "ya29.test",
            "token_type": "Bearer",
            "refresh_token": "1//refresh",
            "expires_in": 3600
        });
        let encoded = format_rclone_token(&raw, 1_700_000_000).unwrap();
        assert!(!encoded.contains('\n'));
        let parsed: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(parsed["access_token"], "ya29.test");
        assert_eq!(parsed["refresh_token"], "1//refresh");
        assert_eq!(parsed["token_type"], "Bearer");
        assert!(parsed["expiry"].as_str().unwrap().ends_with('Z'));
    }

    #[tokio::test]
    async fn pkce_code_flow_produces_dropbox_authorize_url() {
        let store = OAuthStore::default();
        let started = store
            .start("dropbox", "dbx-client-123", "", false, 1_700_000_000)
            .await
            .unwrap();
        assert_eq!(started["flow"], "code");
        let url = started["authUrl"].as_str().unwrap();
        assert!(url.starts_with("https://www.dropbox.com/oauth2/authorize?"));
        assert!(url.contains("code_challenge_method=S256"));
        assert!(url.contains("token_access_type=offline"));
    }

    #[test]
    fn onedrive_graph_drive_lookup_parses_id_and_type() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let n = stream.read(&mut req).unwrap();
            let text = String::from_utf8_lossy(&req[..n]);
            assert!(
                text.to_ascii_lowercase()
                    .contains("authorization: bearer test-access-tok")
            );
            let body = r#"{"id":"b!drive-abc123","driveType":"personal"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        });
        let url = format!("http://{addr}/v1.0/me/drive");
        let (drive_id, drive_type) = fetch_onedrive_drive(&url, "test-access-tok").unwrap();
        server.join().unwrap();
        assert_eq!(drive_id, "b!drive-abc123");
        assert_eq!(drive_type, "personal");
    }
}
