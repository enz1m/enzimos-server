//! The text installer: the same steps as the web pages, with a keyboard alone.

use std::sync::Arc;
use std::time::Instant;

use crate::engine::{LOG, Step};
use crate::keyboards::KEYBOARDS;
use crate::plan::{self, Network};
use crate::session::{Confirmed, DiskView, Draft, Phase, Power, Protection, Session, Way, Who};
use crate::terminal::{Key, Line, Look, Page, Terminal, line};
use crate::texts::{LANGUAGES, Text};
use crate::web::Web;

/// Languages whose letters the kernel's own text screen can draw.
const CONSOLE_LANGUAGES: [&str; 3] = ["en", "id", "ru"];
const STEPS: usize = 6;

enum Answer<T> {
    Next(T),
    Back,
}
use Answer::{Back, Next};

fn no_hint(_: &TextInstaller, _: &str) -> String {
    String::new()
}

struct Item {
    lines: Vec<String>,
    usable: bool,
}

fn item(text: impl Into<String>) -> Item {
    Item {
        lines: vec![text.into()],
        usable: true,
    }
}

pub struct TextInstaller {
    session: Arc<Session>,
    terminal: Terminal,
    step: usize,
    /// The phase of the page on the screen; another computer can change it.
    phase: usize,
    /// Shown on the first page, such as why there are no graphics.
    pub notice: Option<Text>,
    /// The door for another computer, whose address and code this screen
    /// shows while the installation is done from there.
    pub web: Option<Arc<Web>>,
}

impl TextInstaller {
    pub fn new(session: Arc<Session>, terminal: Terminal) -> Self {
        Self {
            session,
            terminal,
            step: 1,
            phase: 0,
            notice: None,
            web: None,
        }
    }

    fn say(&self, text: &Text) -> String {
        text.say(&self.session.state().draft.language)
    }

    fn t(&self, key: &'static str) -> String {
        self.say(&Text::new(key))
    }

    fn draw(&mut self, lines: Vec<Line>, keys: &'static str) {
        let corner = if self.step == 0 {
            String::new()
        } else {
            self.say(
                &Text::new("step-of")
                    .with("step", &self.step.to_string())
                    .with("all", &STEPS.to_string()),
            )
        };
        let (title, keys) = (self.t("title"), self.t(keys));
        self.terminal.draw(&Page {
            title: &title,
            corner: &corner,
            lines,
            keys: &keys,
        });
    }

    fn head(&self, title: &str, intro: &str) -> Vec<Line> {
        let mut lines = vec![line(Look::Strong, title), line(Look::Plain, "")];
        if !intro.is_empty() {
            lines.extend(intro.lines().map(|text| line(Look::Plain, text)));
            lines.push(line(Look::Plain, ""));
        }
        lines
    }

    /// A list. Up and down skip what can't be chosen.
    fn choose(
        &mut self,
        title: &str,
        intro: &str,
        items: &[Item],
        mut chosen: usize,
        keys: &'static str,
    ) -> Answer<usize> {
        self.terminal.forget_typing();
        if !items.get(chosen).is_some_and(|i| i.usable) {
            chosen = items.iter().position(|i| i.usable).unwrap_or(0);
        }
        loop {
            let mut lines = self.head(title, intro);
            for (index, item) in items.iter().enumerate() {
                for (row, text) in item.lines.iter().enumerate() {
                    let mark = if index == chosen && row == 0 {
                        ">"
                    } else {
                        " "
                    };
                    let look = match (index == chosen, item.usable, row) {
                        (true, ..) => Look::Chosen,
                        (_, false, _) | (_, _, 1..) => Look::Faint,
                        _ => Look::Plain,
                    };
                    lines.push(line(look, format!("{mark} {text}")));
                }
            }
            self.draw(lines, keys);
            match self.terminal.key() {
                Some(Key::Up) => {
                    chosen = (0..chosen).rfind(|i| items[*i].usable).unwrap_or(chosen);
                }
                Some(Key::Down) => {
                    let mut below = chosen + 1..items.len();
                    chosen = below.find(|i| items[*i].usable).unwrap_or(chosen);
                }
                Some(Key::Enter) if items[chosen].usable => return Next(chosen),
                Some(Key::Back) => return Back,
                None if self.moved_on() => return Back,
                _ => {}
            }
        }
    }

    /// A line to type. `problem` is what was wrong with the last try.
    fn field(
        &mut self,
        mut lines_before: Vec<Line>,
        label: &str,
        value: &str,
        hint: &dyn Fn(&Self, &str) -> String,
        problem: &str,
        keys: &'static str,
    ) -> Answer<String> {
        self.terminal.forget_typing();
        let mut value = value.to_owned();
        let before = std::mem::take(&mut lines_before);
        loop {
            let mut lines: Vec<Line> = before
                .iter()
                .map(|l| line(l.look, l.text.clone()))
                .collect();
            if !label.is_empty() {
                lines.push(line(Look::Plain, label));
            }
            lines.push(line(Look::Chosen, format!("> {value}_")));
            if !problem.is_empty() {
                lines.push(line(Look::Problem, problem));
            } else {
                lines.push(line(Look::Faint, hint(self, &value)));
            }
            self.draw(lines, keys);
            match self.terminal.key() {
                Some(Key::Enter) => return Next(value.trim().to_owned()),
                Some(Key::Back) => return Back,
                Some(Key::Erase) => {
                    value.pop();
                }
                Some(Key::Char(letter)) if value.chars().count() < 200 => value.push(letter),
                None if self.moved_on() => return Back,
                _ => {}
            }
        }
    }

    fn change(&self, change: impl FnOnce(&mut Draft)) {
        let mut draft = self.session.state().draft.clone();
        change(&mut draft);
        let _ = self.session.choose(draft);
    }

    fn draft(&self) -> Draft {
        self.session.state().draft.clone()
    }

    fn phase_now(&self) -> usize {
        let state = self.session.state();
        match (&state.phase, state.way) {
            (Phase::Choosing, Way::Web) => 5,
            (Phase::Choosing, _) => 0,
            (Phase::Countdown { .. } | Phase::Installing { .. }, _) => 1,
            (Phase::Failed(_), _) => 2,
            (Phase::Done(_), _) => 3,
            (Phase::Over(_), _) => 4,
        }
    }

    fn moved_on(&self) -> bool {
        self.phase_now() != self.phase
    }

    pub fn run(&mut self) {
        let mut page = 0_usize;
        self.session.look();
        loop {
            self.phase = self.phase_now();
            match self.phase {
                0 => {
                    let forward = match page {
                        0 => self.language(),
                        1 => self.keyboard(),
                        2 => self.disk(),
                        3 => self.name(),
                        4 => self.network(),
                        _ => self.review(),
                    };
                    page = if forward {
                        (page + 1).min(5)
                    } else {
                        page.saturating_sub(1)
                    };
                }
                1 => {
                    self.progress();
                    // A changed disk leads back to the review, or to the list without it.
                    if self.draft().page == "disk" {
                        page = 2;
                    }
                }
                2 => {
                    self.failed();
                    page = 2;
                }
                3 => self.done(),
                5 => self.sign(),
                _ => {
                    self.over();
                    return;
                }
            }
        }
    }

    fn sign(&mut self) {
        self.step = 0;
        let Some(web) = self.web.clone() else {
            self.session.go(Way::Text);
            return;
        };
        self.terminal.forget_typing();
        while !self.moved_on() {
            let sign = web.sign();
            let mut intro = String::new();
            if let Some(notice) = &self.notice {
                intro = self.say(notice);
            }
            let mut lines = self.head(&self.t("screen-title"), &intro);
            let gap = || line(Look::Plain, "");
            if let Some(guest) = &sign.guest {
                let who = self.say(&Text::new("screen-connected").with("who", guest));
                lines.push(line(Look::Strong, who));
                lines.push(line(Look::Plain, self.t("screen-connected-about")));
                lines.push(gap());
                lines.push(line(Look::Plain, self.t("screen-again")));
            } else if sign.addresses.is_empty() {
                let why = if sign.public {
                    "screen-public"
                } else {
                    "screen-no-network"
                };
                lines.push(line(Look::Problem, self.t(why)));
            } else {
                lines.push(line(Look::Plain, self.t("screen-open")));
                for address in &sign.addresses {
                    lines.push(line(Look::Strong, format!("    {address}")));
                }
                lines.push(gap());
                lines.push(line(Look::Plain, self.t("screen-code")));
            }
            if let Some(seconds) = sign.shut_for {
                let wait = Text::new("screen-locked").with("seconds", &seconds.to_string());
                lines.push(line(Look::Problem, self.say(&wait)));
            } else if !sign.addresses.is_empty() {
                let (first, last) = sign.code.split_at(3);
                lines.push(line(Look::Strong, format!("    {first} {last}")));
            }
            if sign.guest.is_none() && !sign.addresses.is_empty() {
                lines.push(gap());
                lines.push(line(Look::Plain, self.t("screen-warning")));
                lines.push(line(Look::Strong, format!("    {}", sign.fingerprint)));
            }
            self.draw(lines, "text-keys-screen");
            if self.terminal.key() == Some(Key::Back) {
                web.disconnect();
                self.session.go(Way::Text);
            }
        }
    }

    fn language(&mut self) -> bool {
        self.step = 1;
        let console = self.terminal.console;
        let languages: Vec<_> = LANGUAGES
            .iter()
            .filter(|(tag, ..)| !console || CONSOLE_LANGUAGES.contains(tag))
            .collect();
        let now = self.draft().language;
        let chosen = languages.iter().position(|(tag, ..)| *tag == now);
        let items: Vec<_> = languages.iter().map(|(_, name, _)| item(*name)).collect();
        let mut intro = self.t("start-intro");
        if let Some(notice) = &self.notice {
            intro = format!("{} {intro}", self.say(notice));
        }
        let title = self.t("language");
        match self.choose(
            &title,
            &intro,
            &items,
            chosen.unwrap_or(0),
            "text-keys-first",
        ) {
            Next(index) => {
                let tag = languages[index].0;
                self.change(|draft| draft.language = tag.into());
                true
            }
            Back => false,
        }
    }

    fn keyboard(&mut self) -> bool {
        self.step = 1;
        let now = self.draft().keyboard;
        let chosen = KEYBOARDS.iter().position(|k| k.id == now).unwrap_or(0);
        let items: Vec<_> = KEYBOARDS
            .iter()
            // The console can't draw every keyboard's own name.
            .map(|k| match (self.terminal.console, k.id) {
                (true, "jp") => item("Japanese"),
                (true, "gr") => item("Greek"),
                (true, "ru") => item("Russian"),
                (true, "ua") => item("Ukrainian"),
                _ => item(k.name),
            })
            .collect();
        let title = self.t("keyboard");
        match self.choose(&title, "", &items, chosen, "text-keys-choose") {
            Next(index) => {
                self.change(|draft| draft.keyboard = KEYBOARDS[index].id.into());
                true
            }
            Back => false,
        }
    }

    fn disk_name(&self, disk: &DiskView) -> String {
        let model = if disk.model.is_empty() {
            disk.name.as_str()
        } else {
            &disk.model
        };
        format!("{model} · {}", disk.size)
    }

    fn disk_serial(&self, disk: &DiskView) -> String {
        if disk.serial.is_empty() {
            self.t("disk-serial-none")
        } else {
            self.say(&Text::new("disk-serial").with("serial", &disk.serial))
        }
    }

    fn disk(&mut self) -> bool {
        self.step = 2;
        loop {
            let disks = self.session.state().disks.clone();
            let mut items: Vec<Item> = disks
                .iter()
                .map(|disk| {
                    let mut lines = vec![
                        self.disk_name(disk),
                        format!(
                            "{} · {} · {}",
                            self.say(&disk.kind),
                            self.disk_serial(disk),
                            disk.name
                        ),
                    ];
                    lines.push(self.say(disk.refused.as_ref().unwrap_or(&disk.holds)));
                    Item {
                        usable: disk.refused.is_none(),
                        lines,
                    }
                })
                .collect();
            let usable = items.iter().any(|i| i.usable);
            items.push(item(self.t("disk-again")));
            let now = self.draft().disk;
            let chosen = disks.iter().position(|d| d.id == now && !now.is_empty());
            let (title, intro) = match (usable, disks.is_empty()) {
                (true, _) => (self.t("disk-title"), self.t("disk-intro")),
                (_, false) => (self.t("disk-none-title"), self.t("disk-none")),
                _ => (self.t("disk-none-title"), self.t("disk-none-found")),
            };
            match self.choose(
                &title,
                &intro,
                &items,
                chosen.unwrap_or(0),
                "text-keys-choose",
            ) {
                Back => return false,
                Next(index) if index == disks.len() => self.session.look(),
                Next(index) => {
                    self.change(|draft| draft.disk = disks[index].id.clone());
                    return true;
                }
            }
        }
    }

    fn name(&mut self) -> bool {
        self.step = 3;
        let mut value = self.draft().hostname;
        if value == "tower" {
            value = enzimos_server_system::network::names::suggested();
        }
        let mut problem = String::new();
        loop {
            let title = self.t("server-name");
            let hint = |this: &Self, name: &str| {
                this.say(&Text::new("server-name-hint").with("name", name))
            };
            let head = self.head(&title, "");
            match self.field(head, "", &value, &hint, &problem, "text-keys-type") {
                Back => return false,
                Next(typed) => match plan::checked_name(&typed) {
                    Ok(name) => {
                        self.change(|draft| draft.hostname = name);
                        return true;
                    }
                    Err(why) => {
                        problem = self.say(&why);
                        value = typed;
                    }
                },
            }
        }
    }

    fn network(&mut self) -> bool {
        self.step = 4;
        loop {
            let title = self.t("network");
            let items = [
                Item {
                    lines: vec![self.t("network-auto"), self.t("network-auto-about")],
                    usable: true,
                },
                item(self.t("network-fixed")),
            ];
            let now = self.draft().network;
            let chosen = usize::from(now != Network::Automatic);
            match self.choose(&title, "", &items, chosen, "text-keys-choose") {
                Back => return false,
                Next(0) => {
                    self.change(|draft| draft.network = Network::Automatic);
                    return true;
                }
                Next(_) => {
                    if self.fixed(now) {
                        return true;
                    }
                }
            }
        }
    }

    fn fixed(&mut self, now: Network) -> bool {
        let mut values = match now {
            Network::Fixed {
                address,
                gateway,
                dns,
            } => [address, gateway, dns.join(" ")],
            Network::Automatic => Default::default(),
        };
        let fields = [
            ("network-address", "network-address-hint"),
            ("network-gateway", "network-gateway-hint"),
            ("network-dns", "network-dns-hint"),
        ];
        let (mut at, mut problem) = (0, String::new());
        loop {
            let title = self.t("network-fixed");
            let mut head = self.head(&title, "");
            for (index, (label, _)) in fields.iter().enumerate().take(at) {
                head.push(line(
                    Look::Faint,
                    format!("{}: {}", self.t(label), values[index]),
                ));
            }
            let label = self.t(fields[at].0);
            let hint = |this: &Self, _: &str| this.t(fields[at].1);
            match self.field(head, &label, &values[at], &hint, &problem, "text-keys-type") {
                Back if at == 0 => return false,
                Back => at -= 1,
                Next(mut typed) => {
                    if at == 0 && typed.parse::<std::net::Ipv4Addr>().is_ok() {
                        typed = format!("{typed}/{}", plan::network_length());
                    }
                    values[at] = typed;
                    at += 1;
                }
            }
            problem.clear();
            if at == fields.len() {
                let network = Network::Fixed {
                    address: values[0].clone(),
                    gateway: values[1].clone(),
                    dns: values[2].split_whitespace().map(str::to_owned).collect(),
                };
                match plan::check_network(&network) {
                    Ok(()) => {
                        if let Some(warning) = plan::outside_network(&network) {
                            let options = [item(self.t("back")), item(self.t("network-continue"))];
                            if !matches!(
                                self.choose(
                                    &title,
                                    &self.say(&warning),
                                    &options,
                                    0,
                                    "text-keys-choose"
                                ),
                                Next(1)
                            ) {
                                at = 0;
                                continue;
                            }
                        }
                        self.change(|draft| draft.network = network);
                        return true;
                    }
                    Err(why) => {
                        problem = self.say(&why);
                        at = usize::from(why.key == "problem-gateway");
                    }
                }
            }
        }
    }

    fn secret(&mut self, label: &'static str, problem: &str, excluded: &str) -> Answer<String> {
        self.terminal.forget_typing();
        let mut value = String::new();
        loop {
            let mut lines = self.head(&self.t("disk-encrypt"), &self.t("review-key-typed"));
            lines.push(line(Look::Plain, self.t("disk-rule")));
            if !excluded.is_empty() {
                lines.push(line(
                    Look::Plain,
                    self.say(&Text::new("disk-unavailable").with("symbols", excluded)),
                ));
            }
            lines.push(line(Look::Plain, self.t(label)));
            lines.push(line(
                Look::Chosen,
                format!("> {}_", "*".repeat(value.chars().count())),
            ));
            lines.push(line(Look::Problem, problem));
            self.draw(lines, "text-keys-type");
            match self.terminal.key() {
                Some(Key::Enter) => return Next(value),
                Some(Key::Back) => return Back,
                Some(Key::Erase) => {
                    value.pop();
                }
                Some(Key::Char(letter)) => value.push(letter),
                None if self.moved_on() => return Back,
                _ => {}
            }
        }
    }

    fn review(&mut self) -> bool {
        self.step = 5;
        let tpm = self.session.machine.has_tpm();
        let about = if tpm {
            "review-key-tpm"
        } else {
            "review-key-typed"
        };
        let items = [
            Item {
                lines: vec![self.t("disk-encrypt"), self.t(about)],
                usable: true,
            },
            Item {
                lines: vec![self.t("disk-plain"), self.t("disk-risk")],
                usable: true,
            },
        ];
        let notice = self.session.state().notice.clone();
        let Next(choice) = self.choose(
            &self.t("review-key"),
            &notice.map(|n| self.say(&n)).unwrap_or_default(),
            &items,
            usize::from(!self.draft().encrypted),
            "text-keys-choose",
        ) else {
            return false;
        };
        self.change(|draft| draft.encrypted = choice == 0);
        let mut protection = Protection {
            encrypted: choice == 0,
            passphrase: String::new(),
            confirmation: String::new(),
        };
        if protection.encrypted && !tpm {
            let excluded = crate::keyboards::find(&self.draft().keyboard)
                .unwrap()
                .unavailable();
            let mut problem = String::new();
            loop {
                let Next(passphrase) = self.secret("disk-passphrase", &problem, &excluded) else {
                    return false;
                };
                if !enzimos_server_system::disk_passphrase::valid(&passphrase, &excluded) {
                    problem = self.t("disk-rule");
                    continue;
                }
                let Next(confirmation) = self.secret("disk-confirm", "", &excluded) else {
                    return false;
                };
                if passphrase == confirmation {
                    protection.passphrase = passphrase;
                    protection.confirmation = confirmation;
                    break;
                }
                problem = self.t("problem-passphrase");
            }
        }
        self.step = 6;
        let draft = self.draft();
        let disks = self.session.state().disks.clone();
        let Some(disk) = disks.iter().find(|d| d.id == draft.disk) else {
            return false;
        };
        let erase = disk.erase.clone();
        let notice = self.session.state().notice.clone();
        let mut lines = self.head(&self.t("review-title"), "");
        let named = |key, value: &str| line(Look::Plain, format!("{}: {value}", self.t(key)));
        lines.push(named("review-name", &draft.hostname));
        let network = match &draft.network {
            Network::Automatic => self.t("network-auto"),
            Network::Fixed { address, .. } => address.clone(),
        };
        lines.push(named("network", &network));
        let key = if !protection.encrypted {
            "disk-risk"
        } else if tpm {
            "review-key-tpm"
        } else {
            "review-key-typed"
        };
        lines.push(line(Look::Plain, self.t(key)));
        let untouched = |other: &DiskView| other.id != disk.id && !disk.shares_pool(other);
        if disks.len() == 1 {
            let none = self.t("review-untouched-none");
            lines.push(named("review-untouched", &none));
        } else if disks.iter().any(&untouched) {
            lines.push(named("review-untouched", ""));
            for other in disks.iter().filter(|d| untouched(d)) {
                let text = format!("  {}: {}", self.disk_name(other), self.say(&other.holds));
                lines.push(line(Look::Faint, text));
            }
        }
        lines.push(line(Look::Plain, ""));
        // The chosen disk comes last: many other disks push the lines above
        // them off a small screen, never the ones next to the question.
        lines.push(named("review-disk", &self.disk_name(disk)));
        lines.push(line(Look::Faint, format!("  {}", self.disk_serial(disk))));
        if disk.kind.key == "disk-kind-usb" {
            lines.push(line(Look::Plain, self.t("review-usb")));
        }
        lines.push(match &erase {
            Some(_) => {
                let holds = self.say(&disk.holds);
                let text = if disk.holds.key == "holds-installer" {
                    self.t("erase-installer")
                } else {
                    self.say(&Text::new("review-erased").with("holds", &holds))
                };
                line(Look::Problem, format!("  {text}"))
            }
            None => line(Look::Plain, format!("  {}", self.t("review-empty"))),
        });
        if disks
            .iter()
            .any(|d| d.id != disk.id && d.holds.key == "holds-smart-pool")
        {
            lines.push(line(Look::Problem, self.t("review-smart-pool")));
        }
        if !disk.pools.is_empty() {
            lines.push(line(Look::Problem, self.t("review-pool")));
        } else if disk.locked {
            lines.push(line(Look::Problem, self.t("review-locked")));
        }
        if let Some(notice) = &notice {
            lines.push(line(Look::Problem, self.say(notice)));
        }
        let from = self.t("review-start-from");
        lines.push(line(Look::Plain, format!("  {from}")));
        lines.push(line(Look::Plain, ""));
        // Nothing starts from Enter alone: an empty disk needs a word typed
        // too, because a list and Enter chose it.
        let label = match &erase {
            Some(text) => format!("{} {}", self.t("erase-body"), self.say(text)),
            None => self.t("text-review-type"),
        };
        let copy = |lines: &[Line]| -> Vec<Line> {
            let again = lines.iter().map(|l| line(l.look, l.text.clone()));
            again.collect()
        };
        let keys = "text-keys-type";
        if !disk.pools.is_empty() {
            let (label, mut problem) = (self.t("text-pool-type"), String::new());
            loop {
                match self.field(copy(&lines), &label, "", &no_hint, &problem, keys) {
                    Next(typed) if typed.eq_ignore_ascii_case("yes") => break,
                    Next(_) => problem = self.t("problem-pool"),
                    Back => return false,
                }
            }
        }
        let mut problem = String::new();
        loop {
            let copy = copy(&lines);
            let Next(typed) = self.field(copy, &label, "", &no_hint, &problem, keys) else {
                return false;
            };
            if erase.is_none() && !typed.eq_ignore_ascii_case("install") {
                problem = self.t("text-review-wrong");
                continue;
            }
            let confirmed = Confirmed {
                disk: draft.disk.clone(),
                seen: disk.seen.clone(),
                erase: typed,
                erase_pool: !disk.pools.is_empty(),
                protection: protection.clone(),
            };
            match self.session.begin(Who::Here, "", confirmed) {
                Ok(()) => return true,
                Err(why) if why.key.starts_with("erase-type") => {
                    problem = self.say(&Text::new("erase-wrong").with("word", why.arg("word")));
                }
                Err(why) => problem = self.say(&why),
            }
        }
    }

    fn progress(&mut self) {
        self.step = 0;
        loop {
            let countdown = match &self.session.state().phase {
                Phase::Countdown { begins, from, .. } if !from.is_empty() => Some((
                    begins.saturating_duration_since(Instant::now()),
                    from.clone(),
                )),
                _ => None,
            };
            if let Some((left, from)) = countdown {
                let seconds = (left.as_secs() + 1).to_string();
                let title = self.say(&Text::new("countdown-title").with("seconds", &seconds));
                let who = self.say(&Text::new("countdown-screen").with("who", &from));
                let lines = self.head(&title, &who);
                self.draw(lines, "text-keys-stop");
                if self.terminal.key() == Some(Key::Back) {
                    self.session.stop();
                }
                continue;
            }
            let (step, percent) = match self.session.state().phase {
                Phase::Installing { step, percent, .. } => (step, percent),
                Phase::Countdown { .. } => (Step::Check, 0),
                _ => return,
            };
            let mut lines = self.head(&self.t("progress-title"), &self.t("progress-intro"));
            let steps = self.session.state().phase.steps();
            let done = steps.iter().position(|s| *s == step).unwrap_or(0);
            for (index, each) in steps.iter().enumerate() {
                let text = self.say(&each.text());
                lines.push(match index.cmp(&done) {
                    std::cmp::Ordering::Less => line(Look::Plain, format!("* {text}")),
                    std::cmp::Ordering::Equal => line(Look::Strong, format!("> {text}")),
                    std::cmp::Ordering::Greater => line(Look::Faint, format!("  {text}")),
                });
            }
            let full = usize::from(percent) * 50 / 100;
            lines.push(line(Look::Plain, ""));
            lines.push(line(
                Look::Plain,
                format!(
                    "[{}{}] {percent} %",
                    "#".repeat(full),
                    "-".repeat(50 - full)
                ),
            ));
            self.draw(lines, "text-keys-wait");
            let _ = self.terminal.key();
        }
    }

    fn failed(&mut self) {
        self.step = 0;
        let (step, changed, text, detail, key) = match &self.session.state().phase {
            Phase::Failed(failure) => (
                failure.step,
                failure.changed,
                failure.text.clone(),
                failure.detail.clone(),
                failure.recovery_key.clone(),
            ),
            _ => return,
        };
        if let Some(key) = key
            && !self.session.state().key_written
            && !self.show_key("failed-title", &key.0, "failed-key")
        {
            return;
        }
        let step = self.say(&step.text());
        let mut parts = vec![self.say(&Text::new("failed-at").with("step", &step))];
        parts.push(match text {
            Some(text) => self.say(&text),
            None if changed => self.t("failed-changed"),
            None => self.t("failed-unchanged"),
        });
        parts.push(self.t("failed-advice"));
        parts.push(detail);
        let intro = parts.join("\n\n");
        let items = [
            item(self.t("failed-again")),
            item(self.t("failed-log")),
            item(self.t("done-restart")),
            item(self.t("done-off")),
        ];
        let title = self.t("failed-title");
        match self.choose(&title, &intro, &items, 0, "text-keys-first") {
            Next(0) => self.session.again(),
            Next(1) => self.show_log(),
            Next(2) => self.power(Power::Restart),
            Next(_) => self.power(Power::Off),
            Back => {}
        }
    }

    fn show_log(&mut self) {
        let log = self.session.log();
        let recent: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        let title = self.t("failed-log-lines");
        let place = self.say(&Text::new("text-log-place").with("path", LOG));
        let items: Vec<_> = recent[recent.len().saturating_sub(200)..]
            .iter()
            .map(|l| item(*l))
            .collect();
        if !items.is_empty() {
            let last = items.len() - 1;
            let _ = self.choose(&title, &place, &items, last, "text-keys-choose");
        }
    }

    /// The recovery key, until somebody confirms that it is written down. False if another
    /// screen went on.
    fn show_key(&mut self, title: &'static str, key: &str, about: &'static str) -> bool {
        let mut problem = String::new();
        loop {
            let mut lines = self.head(&self.t(title), "");
            lines.push(line(Look::Strong, self.t("done-key-title")));
            lines.push(line(Look::Plain, ""));
            lines.push(line(Look::Strong, format!("    {key}")));
            lines.push(line(Look::Plain, ""));
            lines.push(line(Look::Plain, self.t(about)));
            lines.push(line(Look::Plain, ""));
            let label = self.t("text-type-key");
            match self.field(lines, &label, "", &no_hint, &problem, "text-keys-enter") {
                Next(typed) if typed.eq_ignore_ascii_case("yes") => break,
                _ if self.moved_on() => return false,
                _ => problem = label,
            }
        }
        self.session.key_written();
        true
    }

    fn done(&mut self) {
        self.step = 0;
        let (key, tpm, secure, fingerprint, start_menu) = match &self.session.state().phase {
            Phase::Done(installed) => (
                installed.recovery_key.clone(),
                installed.tpm,
                installed.secure,
                installed.fingerprint.clone(),
                installed.start_menu.clone(),
            ),
            _ => return,
        };
        let about = if tpm {
            "done-key-about"
        } else {
            "done-key-typed"
        };
        if let Some(key) = key
            && !self.show_key("done-title", &key, about)
        {
            return;
        }
        let draft = self.draft();
        let mut next = vec![format!("1. {}", self.t("done-next-medium"))];
        if let Some(disk) = start_menu {
            let text = Text::new("done-next-menu").with("disk", &disk);
            next.push(format!("2. {}", self.say(&text)));
        }
        if secure != Some(false) {
            let number = next.len() + 1;
            let known = secure == Some(true) && fingerprint.is_some();
            let text = if known {
                "done-next-secure"
            } else {
                "done-next-secure-general"
            };
            next.push(format!("{number}. {}", self.t(text)));
            if let Some(fingerprint) = fingerprint {
                if !known {
                    next.push(format!("     {}", self.t("done-next-fingerprint")));
                }
                next.push(format!("     {fingerprint}"));
            }
        }
        let number = next.iter().filter(|l| !l.starts_with(' ')).count() + 1;
        next.push(format!("{number}. {}", self.t("done-next-open")));
        let now = crate::web::addresses().0;
        for (i, address) in plan::addresses(&draft.hostname, &draft.network, &now)
            .iter()
            .enumerate()
        {
            if i == 1 {
                next.push(format!("     {}", self.t("done-next-other")));
            }
            next.push(format!("     {address}"));
        }
        for (i, key) in ["done-next-warning", "done-next-code", "done-next-update"]
            .into_iter()
            .enumerate()
        {
            next.push(format!("{}. {}", number + 1 + i, self.t(key)));
        }
        let items = [item(self.t("done-restart")), item(self.t("done-off"))];
        let title = self.t("done-next-title");
        let mut chosen = 0;
        self.terminal.forget_typing();
        loop {
            let mut lines = self.head(&title, "");
            for text in &next {
                lines.push(line(Look::Plain, text.clone()));
                lines.push(line(Look::Plain, ""));
            }
            for (index, item) in items.iter().enumerate() {
                let (mark, look) = if index == chosen {
                    (">", Look::Chosen)
                } else {
                    (" ", Look::Plain)
                };
                lines.push(line(look, format!("{mark} {}", item.lines[0])));
            }
            self.draw(lines, "text-keys-first");
            match self.terminal.key() {
                Some(Key::Up) => chosen = 0,
                Some(Key::Down) => chosen = 1,
                None if self.moved_on() => return,
                Some(Key::Enter) => {
                    self.power([Power::Restart, Power::Off][chosen]);
                    return;
                }
                _ => {}
            }
        }
    }

    fn power(&self, action: Power) {
        // Allowed here: the installation failed, or the key was confirmed.
        let _ = self.session.power(action, false);
    }

    fn over(&mut self) {
        let off = matches!(self.session.state().phase, Phase::Over(Power::Off));
        let title = if off {
            "done-switched-off"
        } else {
            "done-restarting"
        };
        let lines = self.head(&self.t(title), &self.t("done-next-medium"));
        self.draw(lines, "text-keys-wait");
    }
}
