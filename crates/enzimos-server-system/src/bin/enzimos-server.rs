//! Fixed local actions only. No shell, dashboard IPC or shared console files.
use enzimos_server_system::automation::authority::{Enrollment, Guard};
use enzimos_server_system::way_back::{Reply, Request, SECONDS, ask};
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::termios::{self, LocalFlags, SetArg};
use std::io::{self, IsTerminal, Write};
use std::os::fd::AsFd;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

/// One key, without Enter. None when nobody presses one in time.
fn key(seconds: u64) -> io::Result<Option<char>> {
    io::stdout().flush()?;
    let stdin = io::stdin();
    let original = termios::tcgetattr(&stdin)?;
    let mut single = original.clone();
    single
        .local_flags
        .remove(LocalFlags::ECHO | LocalFlags::ICANON);
    termios::tcsetattr(&stdin, SetArg::TCSAFLUSH, &single)?;
    let mut fds = [PollFd::new(stdin.as_fd(), PollFlags::POLLIN)];
    let wait = u16::try_from(seconds * 1000).unwrap_or(u16::MAX);
    let mut byte = [0];
    let pressed = match poll(&mut fds, wait) {
        Ok(0) => Ok(None),
        Ok(_) => nix::unistd::read(&stdin, &mut byte).map(Some),
        Err(e) => Err(e),
    };
    termios::tcsetattr(&stdin, SetArg::TCSAFLUSH, &original)?;
    match pressed? {
        Some(0) => Err(io::Error::other("Terminal closed")),
        Some(_) => Ok(Some(byte[0] as char)),
        None => Ok(None),
    }
}

const PAUSE: u64 = 60;

fn wait_for_key(text: &str) -> io::Result<()> {
    print!("\n  {text}\n\n  Press any key to go back.");
    key(PAUSE).map(drop)
}

fn new_password() -> io::Result<()> {
    let title = "\n  Give an administrator a new password\n";
    clear();
    println!("{title}");
    let list = match ask(&Request::Administrators) {
        Ok(Reply::Administrators { list }) => list,
        Ok(Reply::TurnedOff) => {
            return wait_for_key("An administrator turned this off in Settings, Security.");
        }
        _ => return wait_for_key("The server is not ready yet. Try again in a minute."),
    };
    if list.is_empty() {
        return wait_for_key("There is no administrator yet. Set the server up first.");
    }
    println!("  Who needs it?\n");
    for (i, person) in list.iter().enumerate() {
        println!("    {}   {}", i + 1, person.name);
    }
    println!("\n  Your files, shares, apps and pools stay as they are.");
    println!("  This person is signed out everywhere.\n");
    // More than nine need two digits.
    let choice = if list.len() < 10 {
        print!("  Press a number, or 0 to go back.");
        key(PAUSE)?.and_then(|c| c.to_digit(10)).unwrap_or(0) as usize
    } else {
        print!("  Type a number and press Enter, or 0 to go back: ");
        line(60_000).unwrap_or_default().parse().unwrap_or(0)
    };
    let Some(person) = choice.checked_sub(1).and_then(|i| list.get(i)) else {
        return Ok(());
    };
    let title = format!("\n  A new password for {}\n", person.name);
    let mut two_step_off = false;
    if person.two_step {
        clear();
        println!("{title}");
        println!(
            "  {} also needs a code from a phone to sign in.",
            person.name
        );
        println!("  Do you still have that phone?\n");
        println!("    1   Yes, keep asking for the code");
        println!("    2   No, turn the code off\n");
        print!("  Press a number, or 0 to go back.");
        two_step_off = match key(PAUSE)? {
            Some('1') => false,
            Some('2') => true,
            _ => return Ok(()),
        };
    }
    clear();
    println!("{title}");
    let request = Request::NewPassword {
        name: person.name.clone(),
        two_step_off,
    };
    let Ok(Reply::NewPassword { password, address }) = ask(&request) else {
        return wait_for_key("That didn't work. Try again.");
    };
    println!("  Sign in at {address} with\n");
    println!("      User name   {}", person.name);
    println!("      Password    \x1b[1m{password}\x1b[0m\n");
    println!("  It works once and for 30 minutes.");
    println!("  Then you choose your own password.\n");
    println!("  All administrators get a message about this.\n");
    print!("  Press 0 to clear the screen.");
    let until = Instant::now() + Duration::from_secs(SECONDS as u64);
    while Instant::now() < until && key(PAUSE)? != Some('0') {}
    Ok(())
}

fn full_access() -> io::Result<()> {
    clear();
    let (enabled, status) = access();
    println!("{}", format_local_menu(enabled, status));
    print!("  Press a number, or 0 to go back.");
    let choice = match key(PAUSE)? {
        Some('1') => "1",
        Some('2') if enabled => "2",
        Some('3') if enabled => "3",
        _ => return Ok(()),
    };
    println!("\n");
    if let Err(e) = action(choice) {
        println!("{e}")
    }
    std::thread::sleep(Duration::from_secs(3));
    Ok(())
}

fn access() -> (bool, &'static str) {
    match Guard::open() {
        Ok(g) if g.state.enabled() => (true, "on"),
        Ok(_) => (false, "off"),
        Err(_) => (false, "off, storage unavailable"),
    }
}

fn menu() -> io::Result<()> {
    clear();
    println!("\n  enzimOS Server\n\n  What do you want to do?\n");
    println!("    1   Give an administrator a new password");
    println!("    2   Full access for experts ({})\n", access().1);
    println!("  Press a number.\n");
    print!("  Ctrl+Alt+F1 returns to the dashboard.");
    match key(PAUSE)? {
        Some('1') => new_password(),
        Some('2') => full_access(),
        _ => Ok(()),
    }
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

/// Whether a VM could have this computer's graphics and SSDs. Only reads.
fn check_computer() -> io::Result<()> {
    if !nix::unistd::Uid::effective().is_root() {
        return Err(io::Error::other("Run this as root."));
    }
    let state = enzimos_server_system::storage::state::StateFiles::system();
    let check = enzimos_server_system::vms::Vms::system(state).computer_check();
    print!("{}", enzimos_server_vms::computer::text(&check));
    Ok(())
}

fn main() -> io::Result<()> {
    enzimos_server_system::disable_dumps()?;
    use std::os::unix::fs::MetadataExt;
    if std::env::args().skip(1).eq(["check-computer"]) {
        return check_computer();
    }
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
            // A closed terminal ends the unit, which systemd starts again.
            loop {
                menu()?;
            }
        }
        _ => Err(io::Error::other(
            "usage: enzimos-server full-access enable|rotate|disable\n       enzimos-server check-computer",
        )),
    }
}

fn format_local_menu(enabled: bool, status: &str) -> String {
    let more = if enabled {
        "\n    2   Rotate authenticator\n    3   Disable full access"
    } else {
        ""
    };
    format!(
        "\n  Full access for experts ({status})\n\n    1   Enable and enroll full access{more}\n"
    )
}
