use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use enzimos_server_console::{Screen, render};

/// How often addresses and the setup code are read again.
const REFRESH: Duration = Duration::from_secs(5);

fn main() {
    let dir = std::env::args().nth(1).map_or_else(
        || PathBuf::from("/run/enzimos-server-console"),
        PathBuf::from,
    );
    let mut shown = None;
    loop {
        let screen = Screen::read(&dir);
        if shown.as_ref() != Some(&screen) {
            let mut out = std::io::stdout().lock();
            // Clear the screen and home the cursor, then hide the cursor.
            let _ = write!(out, "\x1b[2J\x1b[H\x1b[?25l{}", render(&screen));
            let _ = out.flush();
            shown = Some(screen);
        }
        std::thread::sleep(REFRESH);
    }
}
