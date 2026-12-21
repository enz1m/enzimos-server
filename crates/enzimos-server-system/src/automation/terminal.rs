//! The supervisor retains the master and never records terminal bytes.
use super::{Guard, Mode, runner, scripts};
use data_encoding::BASE64;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::pty::{Winsize, openpty};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::process::{Child, Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;

struct Terminal {
    closing: bool,
    owner: String,
    session: String,
    epoch: Option<u128>,
    opened: Instant,
    input: Instant,
    heartbeat: Instant,
    master: File,
    process: Child,
    _unit: runner::Unit,
}
static LIVE: LazyLock<Mutex<BTreeMap<String, Terminal>>> = LazyLock::new(Default::default);
fn expired(open: u64, idle: u64, lease: u64) -> bool {
    open >= 3600 || idle >= 600 || lease >= 30
}
impl Terminal {
    fn valid(&mut self, guard: Option<&Guard>) -> bool {
        !self.closing
            && !expired(
                self.opened.elapsed().as_secs(),
                self.input.elapsed().as_secs(),
                self.heartbeat.elapsed().as_secs(),
            )
            && self.epoch.is_none_or(|epoch| {
                guard.is_some_and(|g| g.state.enabled() && g.state.epoch() == epoch)
            })
            && matches!(self.process.try_wait(), Ok(None))
    }
}
fn close(key: &str, live: &mut BTreeMap<String, Terminal>) -> io::Result<()> {
    let Some(t) = live.get_mut(key) else {
        return Ok(());
    };
    t.closing = true;
    runner::stop(key)?;
    if t.process.try_wait()?.is_none() {
        t.process.kill()?;
        t.process.wait()?;
    }
    live.remove(key);
    Ok(())
}
pub fn reap() {
    let guard = Guard::open().ok();
    let mut live = LIVE.lock().unwrap();
    let ended: Vec<_> = live
        .iter_mut()
        .filter_map(|(k, t)| (!t.valid(guard.as_ref())).then_some(k.clone()))
        .collect();
    for key in ended {
        if let Err(e) = close(&key, &mut live) {
            tracing::warn!(%e,"retrying terminal shutdown");
        }
    }
}

fn size(rows: u16, cols: u16) -> Winsize {
    Winsize {
        ws_row: rows.clamp(2, 120),
        ws_col: cols.clamp(10, 300),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}
pub(super) fn handle(
    guard: &mut Guard,
    actor: &str,
    session: &str,
    r: super::Request,
    subject: &str,
) -> io::Result<Value> {
    let mut live = LIVE.lock().unwrap();
    if r.action == "logout" {
        let keys: Vec<_> = live
            .iter()
            .filter(|(_, t)| t.session == session)
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            close(&key, &mut live)?;
        }
        return Ok(json!({}));
    }
    if r.action == "terminal-open" {
        if live.len() >= 4 {
            return Err(io::Error::other("Too many open terminals"));
        }
        let mode = r
            .mode
            .ok_or_else(|| io::Error::other("Choose a terminal mode"))?;
        let epoch = if mode == Mode::Root {
            Some(guard.state.epoch())
        } else {
            None
        };
        let key = scripts::id()?;
        let mut unit = runner::unit(&key, &mode, None, &crate::timezone::name())?;
        let pty = openpty(Some(&size(r.rows, r.cols)), None)?;
        fcntl(&pty.master, FcntlArg::F_SETFL(OFlag::O_NONBLOCK))?;
        fcntl(
            &pty.master,
            FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
        )?;
        let slave = File::from(pty.slave);
        guard.audit(
            actor,
            "terminal-open",
            &key,
            if epoch.is_some() { "root" } else { "sandbox" },
        )?;
        let gate =
            "read -r -t 10 gate && [[ $gate == ready ]] && exec /usr/bin/setsid --wait --ctty";
        if let Some(id) = &r.container {
            guard.audit(actor, "container-shell", subject, &key)?;
            unit.cmd.args([
                "-c",
                &format!(r#"{gate} /usr/bin/docker exec -it "$1" /bin/sh"#),
                "console",
                id,
            ]);
        } else {
            unit.cmd
                .args(["-c", &format!("{gate} /usr/bin/bash --noprofile --norc -i")]);
        }
        let process = unit
            .cmd
            .stdin(slave.try_clone()?)
            .stdout(slave.try_clone()?)
            .stderr(slave)
            .spawn()?;
        let opened = Instant::now();
        live.insert(
            key.clone(),
            Terminal {
                closing: true,
                owner: actor.into(),
                session: session.into(),
                epoch,
                opened,
                input: opened,
                heartbeat: opened,
                master: pty.master.into(),
                process,
                _unit: unit,
            },
        );
        // The master is still private. No shell is released until the
        // transient unit is visible and stop-by-name is possible.
        let started = Instant::now();
        while started.elapsed().as_secs() < 8 {
            let t = live.get_mut(&key).unwrap();
            if t.process.try_wait()?.is_some() {
                break;
            }
            if runner::active(&key)? {
                t.master.write_all(b"ready\n")?;
                t.closing = false;
                return Ok(json!({"id":key}));
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        close(&key, &mut live)?;
        return Err(io::Error::other("Terminal could not start"));
    }
    let term = live
        .get_mut(&r.id)
        .filter(|t| t.owner == actor && t.session == session)
        .ok_or_else(|| io::Error::other("Terminal closed"))?;
    if !term.valid(Some(guard)) {
        return Err(io::Error::other("Terminal expired"));
    }
    match r.action.as_str() {
        "terminal-close" => {
            guard.audit(actor, "terminal-close", &r.id, "requested")?;
            close(&r.id, &mut live)?;
        }
        "terminal-heartbeat" => term.heartbeat = Instant::now(),
        "terminal-resize" => {
            let dims = size(r.rows, r.cols);
            if !Command::new("/usr/bin/stty")
                .args([
                    "rows",
                    &dims.ws_row.to_string(),
                    "cols",
                    &dims.ws_col.to_string(),
                ])
                .stdin(Stdio::from(term.master.as_fd().try_clone_to_owned()?))
                .status()?
                .success()
            {
                return Err(io::Error::other("Resize failed"));
            }
        }
        "terminal-activity" => term.input = Instant::now(),
        "terminal-input" | "terminal-reply" => {
            if r.input.is_empty() || r.input.len() > 4096 {
                return Err(io::Error::other("Invalid input size"));
            }
            term.master.write_all(r.input.as_bytes())?;
            if r.action == "terminal-input" {
                term.input = Instant::now();
            }
        }
        "terminal-read" => {
            let mut out = [0; 16384];
            let n = match term.master.read(&mut out) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => 0,
                Err(_) => return Err(io::Error::other("Terminal closed")),
            };
            return Ok(json!({"bytes":BASE64.encode(&out[..n])}));
        }
        _ => return Err(io::Error::other("Invalid terminal request")),
    }
    Ok(json!({}))
}
#[cfg(test)]
mod tests {
    #[test]
    fn lease_input_and_absolute_limits_are_independent() {
        assert!(!super::expired(3599, 599, 29));
        for (age, idle, lease) in [(3600, 0, 0), (600, 600, 0), (30, 0, 30)] {
            assert!(super::expired(age, idle, lease));
        }
    }
}
