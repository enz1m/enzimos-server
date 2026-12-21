//! Fixed local actions only. No shell, dashboard IPC or shared console files.
use enzimos_server_system::automation::authority::{Enrollment, Guard};
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::termios::{self, LocalFlags, SetArg};
use std::io::{self, IsTerminal, Write};
use std::os::fd::AsFd;
use std::time::{SystemTime, UNIX_EPOCH};

fn clear() {
    print!("\x1b[2J\x1b[3J\x1b[H");
    let _ = io::stdout().flush();
}

fn line(timeout: u16) -> io::Result<String> {
    io::stdout().flush()?;
    let input = io::stdin();
    let mut fds = [PollFd::new(input.as_fd(), PollFlags::POLLIN)];
    if poll(&mut fds, timeout)? == 0 {
        return Err(io::Error::other("Timed out"));
    }
    let mut buf = String::new();
    if input.read_line(&mut buf)? == 0 {
        return Err(io::Error::other("Terminal closed"));
    }
    Ok(buf.trim().to_owned())
}

fn action(choice: &str) -> io::Result<()> {
    let rotate = match choice {
        "disable" | "3" => {
            Guard::open()?.disable()?;
            println!("Full access is off.");
            return Ok(());
        }
        "enable" | "1" => false,
        "rotate" | "2" => true,
        _ => return Err(io::Error::other("Choose enable, rotate or disable.")),
    };
    println!(
        "Root scripts and terminals can erase disks, read secrets and permanently change this server. Turning access off cannot undo those changes."
    );
    if rotate {
        println!(
            "Rotation disarms every full-access schedule and invalidates the old authenticator immediately."
        )
    }
    print!("Type ENABLE to continue: ");
    if line(60_000)? != "ENABLE" {
        return Err(io::Error::other("Cancelled"));
    }
    let pending = Enrollment::begin(rotate)?;
    let qr = enzimos_server_console::qr(&pending.uri())
        .ok_or_else(|| io::Error::other("Cannot display QR"))?;
    let stdin = io::stdin();
    let original = termios::tcgetattr(&stdin)?;
    let mut hidden = original.clone();
    hidden.local_flags.remove(LocalFlags::ECHO);
    termios::tcsetattr(&stdin, SetArg::TCSAFLUSH, &hidden)?;
    clear();
    print!("{qr}Scan with your root authenticator. Enter the code within 60 seconds: ");
    let answer = line(60_000);
    clear();
    termios::tcsetattr(&stdin, SetArg::TCSAFLUSH, &original)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs() as i64;
    if !pending.finish(&answer?, now)? {
        return Err(io::Error::other(
            "Code not accepted. Full access remains off.",
        ));
    }
    println!("Full access enabled. Wait for a new code before approving an action.");
    Ok(())
}

fn main() -> io::Result<()> {
    enzimos_server_system::disable_dumps()?;
    use std::os::unix::fs::MetadataExt;
    let input = std::fs::metadata("/proc/self/fd/0")?.rdev();
    for fd in [1, 2] {
        if std::fs::metadata(format!("/proc/self/fd/{fd}"))?.rdev() != input {
            return Err(io::Error::other("Use one terminal for enrollment"));
        }
    }
    if nix::unistd::tcgetpgrp(io::stdin())? != nix::unistd::getpgrp() {
        return Err(io::Error::other("Use the foreground controlling terminal"));
    }

    if !nix::unistd::Uid::effective().is_root()
        || !io::stdin().is_terminal()
        || !io::stdout().is_terminal()
    {
        return Err(io::Error::other("A root terminal is required"));
    }
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [command, choice]
            if command == "full-access"
                && matches!(choice.as_str(), "enable" | "rotate" | "disable") =>
        {
            action(choice)
        }
        [command, url, file, fingerprint] if command == "update-source" => {
            enzimos_server_system::update::local_source(url, file, fingerprint)
                .map_err(|e| io::Error::other(e.to_string()))
        }
        [flag] if flag == "--local-menu" && input == std::fs::metadata("/dev/tty2")?.rdev() => {
            loop {
                clear();
                let (enabled, status) = match Guard::open() {
                    Ok(g) if g.state.enabled() => (true, "On"),
                    Ok(_) => (false, "Off"),
                    Err(_) => (false, "Off (storage unavailable)"),
                };
                println!("{}", format_local_menu(enabled, status));
                print!("Choice: ");
                let Ok(choice) = line(15_000) else { continue };
                if !enabled && matches!(choice.trim(), "2" | "3") {
                    println!("Full access is off.");
                } else if let Err(e) = action(&choice) {
                    println!("{e}")
                }
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
        }
        _ => Err(io::Error::other(
            "usage: enzimos-server full-access enable|rotate|disable",
        )),
    }
}


fn format_local_menu(enabled: bool, status: &str) -> String {
    if enabled {
        format!(
            "enzimOS Server · Full access · {status}\n\n1  Enable and enroll full access\n2  Rotate authenticator\n3  Disable full access\n\nAlt+F1 returns to the dashboard."
        )
    } else {
        format!(
            "enzimOS Server · Full access · {status}\n\n1  Enable and enroll full access\n\nAlt+F1 returns to the dashboard."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::format_local_menu;

    #[test]
    fn local_menu_hides_rotate_and_disable_when_off() {
        let off = format_local_menu(false, "Off");
        assert!(off.contains("1  Enable and enroll full access"));
        assert!(!off.contains("Rotate authenticator"));
        assert!(!off.contains("Disable full access"));

        let on = format_local_menu(true, "On");
        assert!(on.contains("1  Enable and enroll full access"));
        assert!(on.contains("2  Rotate authenticator"));
        assert!(on.contains("3  Disable full access"));
    }
}
