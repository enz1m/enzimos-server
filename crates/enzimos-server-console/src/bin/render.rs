//! Prints `gpu` or `cpu` for the console kiosk, and logs why on stderr.

use std::path::Path;

use enzimos_server_console::rendering::{SETTINGS, decide, read_setting, render_drivers};

fn main() {
    let (setting, problem) = read_setting(Path::new(SETTINGS));
    if let Some(problem) = problem {
        eprintln!("ignoring the console rendering setting: {problem}");
    }
    let (choice, why) = decide(setting, &render_drivers(Path::new("/sys/class/drm")));
    eprintln!("kiosk renders on the {choice}: {why}");
    println!("{choice}");
}
