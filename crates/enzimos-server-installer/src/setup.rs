//! The installer as the medium starts it: the boot menu chose the way, and
//! this keeps the server's own screen showing something useful. The pages
//! run as an account without rights in `enzimos-server-setup-screen.service`.
//! Where they don't come up, the text installer takes the same screen.

use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::engine::log;
use crate::keyboards::{self, Keyboard};
use crate::session::{Machine, Phase, Session, Way};
use crate::terminal::Terminal;
use crate::text::TextInstaller;
use crate::texts::Text;
use crate::web::{Screen, Web};

const PAGES: &str = "/usr/share/enzimos-server-installer/web";
const UNIT: &str = "enzimos-server-setup-screen.service";
const ACCOUNT: &str = "enzimos-server-setup";
/// What the screen's program reads; the account's group may, nobody else.
const HANDOVER: &str = "/run/enzimos-server-setup";
pub const TERMINAL: &str = "/dev/tty1";
/// Pages that aren't there after this long don't come any more.
const PATIENCE: Duration = Duration::from_secs(60);
/// How often the screen's program may end before text takes over.
const RESTARTS: u32 = 3;

/// The way the boot menu chose.
pub fn way(command_line: &str) -> Way {
    let chosen = command_line
        .split_whitespace()
        .filter_map(|word| word.strip_prefix("enzimos.install="))
        .next_back();
    match chosen {
        Some("web") => Way::Web,
        Some("text") => Way::Text,
        _ => Way::Screen,
    }
}

/// Whether the boot menu asked only for a check of the computer.
pub fn only_check() -> bool {
    std::fs::read_to_string("/proc/cmdline")
        .unwrap_or_default()
        .split_whitespace()
        .any(|word| word == "enzimos.install=check")
}

fn hand_over(name: &str, text: &str) -> std::io::Result<()> {
    let path = Path::new(HANDOVER).join(name);
    let _ = std::fs::remove_file(&path);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o640)
        .open(&path)?;
    file.write_all(text.as_bytes())
}

fn systemctl(arguments: &[&str]) -> bool {
    let status = Command::new("systemctl").args(arguments).status();
    status.is_ok_and(|status| status.success())
}

fn show(screen: &Screen, token: &str, keyboard: &Keyboard) -> std::io::Result<()> {
    std::fs::create_dir_all(HANDOVER)?;
    std::fs::set_permissions(HANDOVER, PermissionsExt::from_mode(0o2750))?;
    let group = Command::new("chgrp").args([ACCOUNT, HANDOVER]).status()?;
    if !group.success() {
        return Err(std::io::Error::other("the screen's account is missing"));
    }
    hand_over("certificate.pem", &screen.certificate)?;
    hand_over("token", token)?;
    hand_over(
        "environment",
        &format!(
            "ORIGIN={}\nXKB_DEFAULT_LAYOUT={}\nXKB_DEFAULT_VARIANT={}\nXKB_DEFAULT_OPTIONS={}\n",
            screen.origin, keyboard.layout, keyboard.variant, keyboard.options
        ),
    )
}

/// Shows the pages on the server's screen until the text installer was
/// chosen there or the computer restarts. An error says why there are none.
fn pages(session: &Session, web: &Web, screen: &Screen) -> Result<(), String> {
    let mut keyboard = String::new();
    let mut started = Instant::now();
    let mut ended = 0;
    loop {
        let (way, chosen, over) = {
            let state = session.state();
            // On the first page the keyboard is still being chosen.
            let settled = !matches!(state.draft.page.as_str(), "" | "start");
            let chosen = (settled || keyboard.is_empty()).then(|| state.draft.keyboard.clone());
            (state.way, chosen, matches!(state.phase, Phase::Over(_)))
        };
        if way == Way::Text {
            systemctl(&["stop", UNIT]);
            return Ok(());
        }
        let running = systemctl(&["is-active", "--quiet", UNIT]);
        let other = chosen.filter(|chosen| *chosen != keyboard && !over);
        if other.is_some() || !running {
            if !running && !keyboard.is_empty() {
                ended += 1;
                log(&format!("the screen's program ended ({ended})"));
                if ended > RESTARTS || web.screen_seen().is_none() {
                    return Err("the screen's program ended".into());
                }
            }
            keyboard = other.unwrap_or(keyboard);
            let layout = keyboards::find(&keyboard).unwrap_or(&keyboards::KEYBOARDS[0]);
            show(screen, &web.screen_token, layout).map_err(|e| e.to_string())?;
            if !systemctl(&["restart", UNIT]) {
                return Err("the screen's program didn't start".into());
            }
            started = Instant::now();
        }
        if web.screen_seen().is_none_or(|seen| seen < started) && started.elapsed() > PATIENCE {
            systemctl(&["stop", UNIT]);
            return Err("the pages didn't come up".into());
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Runs until the computer restarts or switches off.
pub fn run(machine: Arc<dyn Machine>, way: Way) -> Result<(), String> {
    let session = Session::new(machine, way);
    let mut notice = None;
    let mut web = None;
    if way != Way::Text {
        session.look();
        let opened = Web::start(Arc::clone(&session), Path::new(PAGES), 443, 0);
        let shown = opened.map_err(|e| e.to_string()).and_then(|opened| {
            let (opened, screen) = opened;
            let shown = pages(&session, &opened, &screen);
            web = Some(opened);
            shown
        });
        if let Err(why) = shown {
            log(&format!("no graphical installer: {why}"));
            notice = Some(Text::new("text-no-graphics"));
            if session.state().way == Way::Screen {
                session.state().way = Way::Text;
            }
        }
    }
    let terminal = Terminal::open(TERMINAL).map_err(|e| format!("{TERMINAL}: {e}"))?;
    let mut text = TextInstaller::new(session, terminal);
    text.notice = notice;
    text.web = web;
    text.run();
    // Until the computer goes down, nothing else may start here.
    std::thread::sleep(Duration::from_secs(120));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boot_menu_chooses_the_way() {
        assert_eq!(
            way("quiet enzimos.install=web lockdown=integrity"),
            Way::Web
        );
        assert_eq!(way("enzimos.install=text"), Way::Text);
        assert_eq!(way("quiet enzimos.installer=text"), Way::Screen);
    }
}
