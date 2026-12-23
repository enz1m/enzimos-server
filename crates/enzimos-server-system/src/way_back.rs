//! What the root-owned menu on tty2 and the API say to each other when an
//! administrator forgot the password: one line of JSON each way over
//! [`SOCKET`]. The API makes the one-time password and keeps only its hash.

use serde::{Deserialize, Serialize};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// Only the API's account and root's group reach this folder.
pub const SOCKET: &str = "/run/enzimos-server-local/way-back.sock";
/// The only unit the API answers.
pub const UNIT: &str = "enzimos-server-full-access.service";
/// A one-time password works this long.
pub const SECONDS: i64 = 30 * 60;
/// Longest line either side accepts.
pub const LIMIT: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "camelCase", deny_unknown_fields)]
pub enum Request {
    Administrators,
    #[serde(rename_all = "camelCase")]
    NewPassword {
        name: String,
        two_step_off: bool,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Administrator {
    pub name: String,
    pub two_step: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "camelCase")]
pub enum Reply {
    #[serde(rename_all = "camelCase")]
    Administrators {
        list: Vec<Administrator>,
    },
    /// Not `Debug`, so that it can't end up in a log.
    #[serde(rename_all = "camelCase")]
    NewPassword {
        password: String,
        address: String,
    },
    Refused,
    /// An administrator turned this off in the dashboard.
    TurnedOff,
}

pub fn ask(request: &Request) -> io::Result<Reply> {
    let mut stream = UnixStream::connect(SOCKET)?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    let mut answer = String::new();
    BufReader::new(stream.take(LIMIT)).read_line(&mut answer)?;
    // The parser's own error could quote the answer.
    serde_json::from_str(&answer).map_err(|_| io::Error::other("No answer"))
}
