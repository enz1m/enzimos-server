//! The keyboards a server can have, for its own screen and for the text
//! console where the recovery key is typed at start.

use serde::Serialize;

pub const DEFAULT: &str = "us";

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Keyboard {
    pub id: &'static str,
    pub name: &'static str,
    #[serde(skip)]
    pub layout: &'static str,
    #[serde(skip)]
    pub variant: &'static str,
    #[serde(skip)]
    pub options: &'static str,
    #[serde(skip)]
    pub console: &'static str,
}

impl Keyboard {
    pub fn unavailable(&self) -> String {
        enzimos_server_system::disk_passphrase::unavailable(self.console, self.layout, self.variant)
    }
}

const fn latin(id: &'static str, name: &'static str, console: &'static str) -> Keyboard {
    Keyboard {
        id,
        name,
        layout: id,
        variant: "",
        options: "",
        console,
    }
}

const fn variant(
    id: &'static str,
    name: &'static str,
    layout: &'static str,
    variant: &'static str,
    console: &'static str,
) -> Keyboard {
    Keyboard {
        id,
        name,
        layout,
        variant,
        options: "",
        console,
    }
}

/// Starts with Latin letters, which names and the recovery key need;
/// Alt+Shift changes to the other alphabet.
const fn second(
    id: &'static str,
    name: &'static str,
    layout: &'static str,
    console: &'static str,
) -> Keyboard {
    Keyboard {
        id,
        name,
        layout,
        variant: "",
        options: "grp:alt_shift_toggle",
        console,
    }
}

pub const KEYBOARDS: [Keyboard; 38] = [
    latin("us", "English (US)", "us"),
    latin("gb", "English (UK)", "uk"),
    latin("ie", "English (Ireland)", "ie"),
    variant(
        "us-intl",
        "English (US, international)",
        "us",
        "intl",
        "us-acentos",
    ),
    variant("dvorak", "English (Dvorak)", "us", "dvorak", "dvorak"),
    variant("colemak", "English (Colemak)", "us", "colemak", "colemak"),
    latin("be", "Belgisch / Belge", "be-latin1"),
    latin("cz", "Čeština", "cz-qwertz"),
    latin("dk", "Dansk", "dk-latin1"),
    latin("de", "Deutsch", "de-latin1"),
    latin("ch", "Deutsch (Schweiz)", "de_CH-latin1"),
    latin("ee", "Eesti", "et"),
    latin("es", "Español", "es"),
    latin("latam", "Español (Latinoamérica)", "la-latin1"),
    latin("fr", "Français", "fr-latin1"),
    latin("ca", "Français (Canada)", "cf"),
    variant("ch-fr", "Français (Suisse)", "ch", "fr", "fr_CH-latin1"),
    latin("hr", "Hrvatski", "croat"),
    latin("is", "Íslenska", "is-latin1"),
    latin("it", "Italiano", "it"),
    latin("lv", "Latviešu", "lv"),
    latin("lt", "Lietuvių", "enzimos-lt"),
    latin("hu", "Magyar", "hu"),
    latin("nl", "Nederlands", "nl"),
    latin("no", "Norsk", "enzimos-no"),
    latin("pl", "Polski", "pl2"),
    latin("pt", "Português", "pt-latin1"),
    latin("br", "Português (Brasil)", "br-abnt2"),
    latin("ro", "Română", "ro"),
    latin("sk", "Slovenčina", "enzimos-sk"),
    latin("si", "Slovenščina", "slovene"),
    latin("fi", "Suomi", "fi"),
    latin("se", "Svenska", "sv-latin1"),
    latin("tr", "Türkçe (Q)", "trq"),
    second("gr", "Ελληνικά", "us,gr", "us"),
    second("ru", "Русский", "us,ru", "ruwin_alt_sh-UTF-8"),
    second("ua", "Українська", "us,ua", "us"),
    latin("jp", "日本語", "jp106"),
];

pub fn find(id: &str) -> Option<&'static Keyboard> {
    KEYBOARDS.iter().find(|keyboard| keyboard.id == id)
}

#[test]
fn own_console_maps_exist() {
    let maps = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packaging/keymaps");
    for keyboard in &KEYBOARDS {
        let map = format!("{maps}/{}.map", keyboard.console);
        assert!(!keyboard.console.starts_with("enzimos-") || std::path::Path::new(&map).exists());
    }
}
