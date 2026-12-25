//! "Check this computer" from the installer's medium: the report about giving
//! devices to VMs, before anything is installed. It opens no disk and changes
//! nothing; the only ways on are to restart or to switch off.

use std::path::Path;

use enzimos_server_protocol::CheckState;
use enzimos_server_vms::computer;
use enzimos_server_vms::host::{HostUses, PciNames, pci_devices};

use crate::engine;
use crate::setup::TERMINAL;
use crate::terminal::{Key, Look, Page, Terminal, line};

/// What the kernel's own text screen can draw.
fn drawable(text: &str) -> String {
    text.replace(['\u{201c}', '\u{201d}'], "\"")
        .replace('\u{2019}', "'")
        .replace('\u{2026}', "..")
}

pub fn run() -> Result<(), String> {
    let root = Path::new("/");
    let devices = pci_devices(root, &HostUses::default(), &PciNames::load(root))?;
    let check = computer::check(root, &devices, true);
    engine::log(&computer::text(&check));
    let mut terminal = Terminal::open(TERMINAL).map_err(|e| format!("{TERMINAL}: {e}"))?;
    let mut chosen = 0;
    loop {
        let mut lines = vec![
            line(Look::Strong, drawable(&check.summary)),
            line(
                Look::Plain,
                "This was only read. No disk was opened and nothing was changed.",
            ),
            line(Look::Plain, ""),
        ];
        for (index, point) in check.points.iter().enumerate() {
            let mark = match point.state {
                CheckState::Good => "OK",
                CheckState::Note => "Note",
                CheckState::Problem => "Problem",
            };
            let look = match (index == chosen, point.state) {
                (true, _) => Look::Chosen,
                (_, CheckState::Problem) => Look::Problem,
                _ => Look::Strong,
            };
            lines.push(line(look, format!("[{mark}] {}", drawable(&point.title))));
            // The chosen point is read in full, also on a small screen.
            if index == chosen {
                lines.push(line(Look::Plain, format!("  {}", drawable(&point.text))));
            }
        }
        terminal.draw(&Page {
            title: "enzimOS Server: check this computer",
            corner: "",
            lines,
            keys: "Up/Down: read   R: restart   O: switch off",
        });
        match terminal.key() {
            Some(Key::Up) => chosen = chosen.saturating_sub(1),
            Some(Key::Down) => chosen = (chosen + 1).min(check.points.len() - 1),
            Some(Key::Char('r' | 'R')) => engine::power("reboot"),
            Some(Key::Char('o' | 'O')) => engine::power("poweroff"),
            _ => {}
        }
    }
}
