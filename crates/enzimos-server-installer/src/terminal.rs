//! A text screen on the console or a serial line: 80 × 25 is enough. It draws
//! one page at a time and reads one key at a time.

use std::fs::File;
use std::io::{Read, Write};

use rustix::termios::{self, OptionalActions, SpecialCodeIndex, Termios};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Enter,
    Back,
    Erase,
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Plain,
    Strong,
    /// The chosen line of a list, or the field that takes the typing.
    Chosen,
    Faint,
    Problem,
}

pub struct Line {
    pub text: String,
    pub look: Look,
}

pub fn line(look: Look, text: impl Into<String>) -> Line {
    Line {
        text: text.into(),
        look,
    }
}

/// One page of the installer.
pub struct Page<'a> {
    pub title: &'a str,
    /// At the end of the top line, such as the step.
    pub corner: &'a str,
    pub lines: Vec<Line>,
    /// The keys that do something here.
    pub keys: &'a str,
}

pub struct Terminal {
    tty: File,
    before: Termios,
    /// The kernel's own text screen, whose font has few alphabets.
    pub console: bool,
    shown: String,
}

impl Terminal {
    pub fn open(path: &str) -> std::io::Result<Self> {
        let tty = File::options().read(true).write(true).open(path)?;
        let before = termios::tcgetattr(&tty)?;
        let mut raw = before.clone();
        raw.make_raw();
        // A read waits a tenth of a second at most, so a page can change by itself.
        raw.special_codes[SpecialCodeIndex::VMIN] = 0;
        raw.special_codes[SpecialCodeIndex::VTIME] = 1;
        termios::tcsetattr(&tty, OptionalActions::Now, &raw)?;
        let name = termios::ttyname(&tty, vec![])?;
        let console = name
            .to_str()
            .ok()
            .and_then(|name| name.strip_prefix("/dev/tty"))
            .is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_digit()));
        if console {
            crate::engine::console_font();
        }
        Ok(Self {
            tty,
            before,
            console,
            shown: String::new(),
        })
    }

    fn size(&self) -> (usize, usize) {
        match termios::tcgetwinsize(&self.tty) {
            Ok(size) if size.ws_col >= 40 && size.ws_row >= 12 => {
                (size.ws_col.into(), size.ws_row.into())
            }
            // A serial line doesn't tell its size.
            _ => (80, 24),
        }
    }

    pub fn draw(&mut self, page: &Page) {
        let (columns, rows) = self.size();
        let text = render(page, columns, rows);
        if text != self.shown {
            let _ = self.tty.write_all(text.as_bytes());
            let _ = self.tty.flush();
            self.shown = text;
        }
    }

    /// The next key, or `None` when nobody typed for a moment.
    pub fn key(&mut self) -> Option<Key> {
        let first = self.byte()?;
        Some(match first {
            b'\r' | b'\n' => Key::Enter,
            0x7f | 0x08 => Key::Erase,
            0x1b => {
                let Some(b'[' | b'O') = self.byte() else {
                    return Some(Key::Back);
                };
                loop {
                    match self.byte()? {
                        b'A' => return Some(Key::Up),
                        b'B' => return Some(Key::Down),
                        0x40..=0x7e => return None,
                        _ => {}
                    }
                }
            }
            0x20..=0x7e => Key::Char(char::from(first)),
            0xc0.. => {
                let mut bytes = vec![first];
                while std::str::from_utf8(&bytes).is_err() && bytes.len() < 4 {
                    bytes.push(self.byte()?);
                }
                Key::Char(std::str::from_utf8(&bytes).ok()?.chars().next()?)
            }
            _ => return None,
        })
    }

    fn byte(&mut self) -> Option<u8> {
        let mut byte = [0];
        matches!(self.tty.read(&mut byte), Ok(1)).then_some(byte[0])
    }

    /// Drops what was typed before a page appeared, so that no key answers a
    /// question nobody has read.
    pub fn forget_typing(&mut self) {
        let _ = termios::tcflush(&self.tty, termios::QueueSelector::IFlush);
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.tty.write_all(b"\x1b[0m\x1b[2J\x1b[H\x1b[?25h");
        let _ = termios::tcsetattr(&self.tty, OptionalActions::Now, &self.before);
    }
}

fn pad(text: &str, columns: usize) -> String {
    format!("{text}{}", " ".repeat(columns.saturating_sub(text.width())))
}

/// Breaks `text` into lines of at most `columns`, at spaces where there are any.
pub fn wrap(text: &str, columns: usize) -> Vec<String> {
    let indent: String = text.chars().take_while(|c| *c == ' ').collect();
    let mut lines = vec![];
    let mut current = indent.clone();
    for word in text[indent.len()..].split_inclusive(' ') {
        if current.width() + word.trim_end().width() > columns && current.width() > indent.width() {
            lines.push(std::mem::replace(&mut current, indent.clone()));
        }
        for letter in word.chars() {
            if current.width() + letter.width().unwrap_or(0) > columns && letter != ' ' {
                lines.push(std::mem::replace(&mut current, indent.clone()));
            }
            current.push(letter);
        }
    }
    lines.push(current);
    lines.iter().map(|l| l.trim_end().to_owned()).collect()
}

fn render(page: &Page, columns: usize, rows: usize) -> String {
    let inside = columns - 4;
    let mut body: Vec<(String, Look)> = vec![];
    for line in &page.lines {
        for part in wrap(&line.text, inside) {
            body.push((part, line.look));
        }
    }
    // The chosen line stays on the screen, with what belongs to it below.
    let room = rows - 5;
    let last = body.iter().rposition(|(_, look)| *look == Look::Chosen);
    let mut top = last.map_or(0, |last| (last + 3).min(body.len()).saturating_sub(room));
    top = top.min(body.len().saturating_sub(room));

    let space = columns.saturating_sub(page.title.width() + page.corner.width() + 4);
    let mut out = format!(
        "\x1b[0m\x1b[2J\x1b[H\x1b[?25l\x1b[7m  {}{}{}  \x1b[0m\r\n",
        page.title,
        " ".repeat(space),
        page.corner
    );
    out.push_str(if top > 0 { "  ↑" } else { "" });
    for (text, look) in body.iter().skip(top).take(room) {
        out.push_str("\r\n  ");
        out.push_str(&match look {
            Look::Plain => text.clone(),
            Look::Strong => format!("\x1b[1m{text}\x1b[0m"),
            Look::Chosen => format!("\x1b[7m{}\x1b[0m", pad(text, inside)),
            Look::Faint => format!("\x1b[36m{text}\x1b[0m"),
            Look::Problem => format!("\x1b[1;31m{text}\x1b[0m"),
        });
    }
    if top + room < body.len() {
        out.push_str("\r\n  ↓");
    }
    out.push_str(&format!("\x1b[{rows};3H\x1b[36m{}\x1b[0m", page.keys));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chosen_line_stays_on_a_small_screen() {
        let mut lines: Vec<Line> = (0..60)
            .map(|n| line(Look::Plain, format!("disk {n}")))
            .collect();
        lines[45].look = Look::Chosen;
        let page = Page {
            title: "Title",
            corner: "1",
            lines,
            keys: "keys",
        };
        let text = render(&page, 80, 24);
        assert!(text.contains("disk 45") && !text.contains("disk 10\x1b"));
        assert!(text.matches("\r\n").count() < 24);
        assert_eq!(wrap("  one two three", 9), ["  one two", "  three"]);
        assert!(wrap("服务器的安装程序", 6).iter().all(|l| l.width() <= 6));
    }
}
