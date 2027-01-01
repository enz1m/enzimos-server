//! `enzimos-server-installer`: installs enzimOS Server from its installer medium onto one boot
//! disk.

mod check;
#[cfg(feature = "demo")]
mod demo;
mod disk;
mod engine;
mod keyboards;
mod machine;
mod plan;
mod session;
mod setup;
mod terminal;
mod text;
mod texts;
mod web;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use engine::{Installed, LOG, inventory, log};
use plan::Answers;
use session::{Machine, Session, Way};

const FW_CFG_ANSWERS: &str = "/sys/firmware/qemu_fw_cfg/by_name/opt/enzimos/server-answers/raw";

fn say(line: &str) {
    println!("{line}");
    log(line);
}

/// What to do next, and the recovery key, once and on screen only: it is never
/// written to the log.
fn show_result(installed: &Installed) {
    if installed.secure != Some(false) {
        let when = match installed.secure {
            Some(_) => "The first start shows the blue MOK manager",
            None => "The first start may show the blue MOK manager",
        };
        let check = match &installed.fingerprint {
            Some(fingerprint) => format!(", and\ncheck that its fingerprint is\n  {fingerprint}"),
            None => ".".into(),
        };
        say(&format!(
            "\n{when}. Choose\n\
             \"Enroll key from disk\" and pick ENROLL_THIS_KEY.cer on the boot disk{check}"
        ));
    }
    if let Some(name) = &installed.start_menu {
        say(&format!(
            "\nThe firmware doesn't start the new system by itself. Open its start menu and\n\
             choose \"{name}\", or the file \\EFI\\BOOT\\BOOTX64.EFI on that disk."
        ));
    }
    let Some(key) = &installed.recovery_key else {
        return;
    };
    println!(
        "\nThe system partition is encrypted. Its recovery key unlocks it if the TPM can't:\n\n    {}\n",
        key.as_str()
    );
    if installed.tpm {
        println!("The TPM unlocks it at every start, as long as the boot chain is unchanged.");
    } else {
        println!("This computer has no TPM: type the recovery key at every start.");
    }
    println!(
        "Write the recovery key down and keep it away from the server. It is not shown again."
    );
}

fn answers_file(args: &[String]) -> Result<Option<Answers>, String> {
    let path = match args {
        [flag, path] if flag == "--answers" => path.clone(),
        [] if Path::new(FW_CFG_ANSWERS).exists() => FW_CFG_ANSWERS.to_owned(),
        [] => return Ok(None),
        _ => return Err("usage: enzimos-server-installer [--boot | --answers FILE]".into()),
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("{path}: {e}"))
}

/// Installs from an answers file, without questions.
fn unattended(answers: &Answers, media: &serde_json::Value) -> Result<(), String> {
    let plan = plan::plan(&inventory()?, answers).map_err(|e| e.english())?;
    log(&serde_json::to_string(&plan).unwrap_or_default());
    let shown = std::cell::Cell::new(None);
    let installed = engine::install(&plan, media, &|step, _| {
        if shown.replace(Some(step)) != Some(step) {
            println!("{}…", step.text().english());
        }
    })
    .map_err(|failure| {
        if let Some(key) = &failure.recovery_key {
            println!(
                "\nThe disk is encrypted already. Its recovery key, shown only now:\n\n    {}\n",
                key.0.as_str()
            );
        }
        let text = failure.text.map(|t| t.english()).unwrap_or_default();
        format!(
            "{}: {text} {}",
            failure.step.text().english(),
            failure.detail
        )
    })?;
    show_result(&installed);
    say("\nenzimOS Server is installed.");
    match answers.after.as_deref() {
        Some("poweroff") => engine::power("poweroff"),
        Some("reboot") => engine::power("reboot"),
        _ => {}
    }
    Ok(())
}

/// The text installer on this terminal.
fn text(machine: Arc<dyn Machine>, terminal: &str) -> Result<(), String> {
    let terminal = terminal::Terminal::open(terminal)
        .map_err(|e| format!("The installer needs a terminal: {e}"))?;
    text::TextInstaller::new(Session::new(machine, Way::Text), terminal).run();
    Ok(())
}

fn start(args: &[String]) -> Result<(), String> {
    #[cfg(feature = "demo")]
    if args.first().is_some_and(|a| a == "--demo") {
        return demo::run(&args[1..]);
    }
    if !engine::effective_root() {
        return Err("The installer must run as root.".to_owned());
    }
    if args == ["--boot"] && setup::only_check() {
        return check::run();
    }
    let media = engine::media()?;
    if !Path::new("/sys/firmware/efi").is_dir() {
        return Err(
            "This computer started the installer without UEFI. enzimOS Server needs UEFI; \
             turn it on in the firmware settings."
                .into(),
        );
    }
    let boot = args == ["--boot"];
    let answers = if boot { None } else { answers_file(args)? };
    let (secure, lockdown) = enzimos_server_system::boot::current();
    say(&enzimos_server_system::boot::describe(
        secure,
        lockdown.as_deref(),
    ));
    match answers {
        Some(answers) => unattended(&answers, &media),
        None if boot => {
            let line = std::fs::read_to_string("/proc/cmdline").unwrap_or_default();
            setup::run(Arc::new(machine::Computer { media }), setup::way(&line))
        }
        None => text(Arc::new(machine::Computer { media }), "/dev/tty"),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match start(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            say(&format!("\n{message}"));
            say(&format!("The installer's log is {LOG}."));
            // Started by the medium, this goes to the journal: the person at
            // the server has to see it too.
            if args == ["--boot"] {
                let _ = std::fs::write(
                    setup::TERMINAL,
                    format!(
                        "\x1bc\r\n  enzimOS Server can't be installed.\r\n\r\n  {message}\r\n\r\n  \
                         Restart the computer to try again. If this comes back, make the\r\n  \
                         installer USB stick again. The log is {LOG}.\r\n"
                    ),
                );
            }
            ExitCode::FAILURE
        }
    }
}
