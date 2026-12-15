use std::path::{Path, PathBuf};
use std::process::ExitCode;

use enzimos_server_theme_export::{ICONS_OUTPUT, OUTPUT, render, render_icons};

fn write(path: &Path, contents: &str) -> bool {
    match std::fs::write(path, contents) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            false
        }
    }
}

fn main() -> ExitCode {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let icons = match render_icons() {
        Ok(icons) => icons,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::FAILURE;
        }
    };
    if write(&root.join(OUTPUT), &render()) && write(&root.join(ICONS_OUTPUT), &icons) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
