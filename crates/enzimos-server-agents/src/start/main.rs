//! Starts one vendor program in its empty room. This is process 1 of the unit:
//! when it ends, everything else in there ends too.
mod clean;
mod request;
mod room;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::{fd::AsFd, unix::net::UnixStream};
use std::path::Path;
use std::process::{Command, Stdio, exit};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

const PROXY: &str = "127.0.0.1:3128";
const WORK: &str = "/tmp/work";

fn main() {
    let arguments: Vec<String> = env::args().skip(1).collect();
    match arguments.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--bridge"] => bridge(),
        [program, user] => start(program, user.parse().unwrap_or(0)),
        // Also what a program gets that takes this for a web browser.
        _ => exit(2),
    }
}

fn answer(line: serde_json::Value) {
    let _ = writeln!(io::stdout(), "{line}");
}

fn refuse(error: &str) -> ! {
    answer(serde_json::json!({"v": 1, "error": error}));
    exit(1)
}

fn start(program: &str, user: u32) {
    let folder = env::var("STATE_DIRECTORY").unwrap_or_default();
    let differences = room::differences(&folder, user);
    if !differences.is_empty() {
        for difference in differences {
            eprintln!("The room isn't as expected: {difference}");
        }
        refuse("room");
    }
    let Some(request) = first_line().as_deref().and_then(request::parse) else {
        refuse("bad-request")
    };
    let Some(arguments) = request::arguments(program, &request, &folder) else {
        refuse("bad-request")
    };
    let binary = if program == "codex" {
        "/program/bin/codex".to_owned()
    } else {
        format!("/program/{program}")
    };
    let Ok(version) = fs::read_to_string("/program/version") else {
        refuse("not-installed")
    };
    match clean::clean(program, Path::new(&folder)) {
        Ok(()) => {}
        Err(clean::Failure::TooLarge) => refuse("too-large"),
        Err(clean::Failure::Other(e)) => {
            eprintln!("Couldn't clean the folder: {e}");
            refuse("failed")
        }
    }
    if fs::create_dir(WORK).is_err() || !open_way_out() {
        refuse("failed");
    }
    let mut command = Command::new(binary);
    command
        .args(arguments)
        .current_dir(WORK)
        .stderr(Stdio::null())
        .env_clear()
        .envs(["HOME", "CODEX_HOME", "CLAUDE_CONFIG_DIR"].map(|name| (name, folder.as_str())))
        .env("GEMINI_HOME", format!("{folder}/.gemini"))
        .envs(["HTTPS_PROXY", "https_proxy"].map(|name| (name, format!("http://{PROXY}"))))
        .envs([
            ("PATH", "/program"),
            ("LANG", "C.UTF-8"),
            ("SSL_CERT_FILE", "/etc/ssl/certs/ca-certificates.crt"),
        ])
        .envs(
            [
                "DISABLE_AUTOUPDATER",
                "DISABLE_UPDATES",
                "CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC",
                "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
                "AGY_ACP_FORCE_FILE_STORAGE",
                "CLAUDE_CODE_DISABLE_BACKGROUND_TASKS",
                "CLAUDE_CODE_DISABLE_CRON",
                "PYTHONUNBUFFERED",
            ]
            .map(|name| (name, "1")),
        )
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        // A tool may wait for the person's answer.
        .env("MCP_TOOL_TIMEOUT", "3600000");
    if request.action == request::Action::SignIn {
        // Antigravity only shows its link if it thinks a browser could open.
        command
            .env("DISPLAY", ":0")
            .env("BROWSER", "/usr/lib/enzimos-server/agent-start");
    }
    answer(
        serde_json::json!({"v": 1, "ready": true, "version": version.trim(), "uid": user, "folder": WORK}),
    );
    thread::spawn(end_with_the_connection);
    match command.status() {
        Ok(status) => exit(status.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("Couldn't start {program}: {e}");
            exit(1)
        }
    }
}

/// Reads byte by byte, because what follows the line belongs to the program.
fn first_line() -> Option<Vec<u8>> {
    let until = Instant::now() + Duration::from_secs(10);
    let mut input = fs::File::from(io::stdin().as_fd().try_clone_to_owned().ok()?);
    let mut line = Vec::new();
    let mut byte = [0];
    loop {
        let left = until.checked_duration_since(Instant::now())?;
        if !wait_for(PollFlags::IN, Some(left))
            || input.read(&mut byte).ok()? == 0
            || line.len() == 4096
        {
            return None;
        }
        if byte[0] == b'\n' {
            return Some(line);
        }
        line.push(byte[0]);
    }
}

fn wait_for(events: PollFlags, limit: Option<Duration>) -> bool {
    let limit = limit.and_then(|limit| Timespec::try_from(limit).ok());
    let input = io::stdin();
    poll(&mut [PollFd::new(&input, events)], limit.as_ref()) == Ok(1)
}

/// systemd doesn't watch the connection, and a program may ignore the end of
/// its input. It gets two seconds to finish writing.
fn end_with_the_connection() {
    while !wait_for(PollFlags::RDHUP, None) {}
    thread::sleep(Duration::from_secs(2));
    exit(0);
}

/// The unit has no network. This passes on to the forwarder, which only
/// connects to the vendor's names.
fn open_way_out() -> bool {
    let Ok(listener) = TcpListener::bind(PROXY) else {
        return false;
    };
    thread::spawn(move || {
        static OPEN: AtomicUsize = AtomicUsize::new(0);
        for near in listener.incoming().flatten() {
            // The forwarder is shared with other people's rooms.
            if OPEN.fetch_add(1, Ordering::SeqCst) < 32 {
                thread::spawn(|| {
                    pass_on(near);
                    OPEN.fetch_sub(1, Ordering::SeqCst);
                });
            } else {
                OPEN.fetch_sub(1, Ordering::SeqCst);
            }
        }
    });
    true
}

fn pass_on(near: TcpStream) -> Option<()> {
    let far = UnixStream::connect("/run/egress.sock").ok()?;
    let (mut from, mut to) = (near.try_clone().ok()?, far.try_clone().ok()?);
    let up = thread::spawn(move || {
        let _ = io::copy(&mut from, &mut to);
        let _ = to.shutdown(Shutdown::Write);
    });
    let (mut from, mut to) = (far, near);
    let _ = io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
    up.join().ok()
}

/// The programs' only tool server: copies between them and the harness.
fn bridge() {
    let Ok(mut from) = UnixStream::connect("/run/bridge/tools.sock") else {
        exit(1)
    };
    let Ok(mut to) = from.try_clone() else {
        exit(1)
    };
    let token = env::var("ENZIMOS_AGENT_BRIDGE").unwrap_or_default();
    if writeln!(to, "{}", serde_json::json!({"token": token})).is_err() {
        exit(1);
    }
    thread::spawn(move || {
        let _ = io::copy(&mut io::stdin(), &mut to);
        let _ = to.shutdown(Shutdown::Write);
    });
    let mut out = io::stdout();
    let mut part = [0; 65536];
    while let Ok(n @ 1..) = from.read(&mut part) {
        if out
            .write_all(&part[..n])
            .and_then(|()| out.flush())
            .is_err()
        {
            break;
        }
    }
}
