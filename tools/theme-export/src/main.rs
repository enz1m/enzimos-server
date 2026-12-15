use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = std::env::args().nth(1).map_or_else(
        || root.join(enzimos_server_theme_export::OUTPUT),
        PathBuf::from,
    );
    match std::fs::write(&path, enzimos_server_theme_export::render()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            ExitCode::FAILURE
        }
    }
}
