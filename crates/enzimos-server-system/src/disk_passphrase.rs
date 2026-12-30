//! Characters that the selected keyboard produces both in the installer and at startup.

use xkbcommon::xkb;

/// For a new passphrase only: unlocking accepts whatever the disk accepts.
pub fn valid(value: &str, unavailable: &str) -> bool {
    (8..=128).contains(&value.len())
        && value.trim() == value
        && value
            .bytes()
            .all(|b| (b' '..=b'~').contains(&b) && !unavailable.contains(char::from(b)))
}

pub(crate) fn installed() -> String {
    let config = std::fs::read_to_string("/etc/vconsole.conf").unwrap_or_default();
    let setting = |name| {
        config
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .unwrap_or("")
            .trim_matches('"')
    };
    unavailable(
        setting("KEYMAP="),
        setting("XKBLAYOUT="),
        setting("XKBVARIANT="),
    )
}

pub fn unavailable(console: &str, layout: &str, variant: &str) -> String {
    let mut missing: String = (' '..='~').collect();
    if let Some(keys) = matching_keys(console, layout, variant) {
        missing.retain(|c| !keys[c as usize]);
    }
    missing
}

fn matching_keys(console: &str, layout: &str, variant: &str) -> Option<[bool; 128]> {
    if console.is_empty() || layout.is_empty() || layout.contains('\0') || variant.contains('\0') {
        return None;
    }
    let output = std::process::Command::new("loadkeys")
        .args(["-u", "-b", "--", console])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    // bkeymap has a presence byte per modifier mask, then 128 native u16s per present mask.
    let bytes = output.stdout.strip_prefix(b"bkeymap")?;
    let (present, tables) = bytes.split_at_checked(256)?;
    let tables = tables.as_chunks::<256>().0;
    let table = |mask: usize| {
        let before = present.get(..mask)?.iter().filter(|&&p| p != 0).count();
        (present[mask] != 0).then(|| tables.get(before)).flatten()
    };
    let symbol =
        |table: &[u8; 256], code: usize| u16::from_ne_bytes([table[2 * code], table[2 * code + 1]]);
    let plain = table(0)?;
    // Which modifier a key is depends on the map: the Czech one has ShiftL on both Shift keys.
    let weight = |code| match symbol(plain, code) {
        s if matches!(s >> 8, 7 | 0xf7) && s & 255 < 8 => Some(1usize << (s & 255)),
        _ => None,
    };
    let (shift, altgr) = (42, 100);
    let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
    let map = xkb::Keymap::new_from_names(
        &context,
        "evdev",
        "pc105",
        layout,
        variant,
        None,
        xkb::KEYMAP_COMPILE_NO_FLAGS,
    )?;
    let mut keys = [false; 128];
    for held in [&[][..], &[shift], &[altgr], &[shift, altgr]] {
        let Some(table) = held
            .iter()
            .try_fold(0, |mask, &code| Some(mask | weight(code)?))
            .and_then(table)
        else {
            continue;
        };
        let mut state = xkb::State::new(&map);
        // XKB numbers evdev keys from 8.
        for &code in held {
            state.update_key(xkb::Keycode::new(code as u32 + 8), xkb::KeyDirection::Down);
        }
        for code in (2..=53).chain([57, 86, 89, 124]) {
            let symbol = symbol(table, code);
            let ascii = usize::from(symbol & 255);
            if matches!(symbol >> 8, 0 | 11 | 0xf0)
                && (32..127).contains(&ascii)
                && state.key_get_utf32(xkb::Keycode::new(code as u32 + 8)) == ascii as u32
            {
                keys[ascii] = true;
            }
        }
    }
    Some(keys)
}

#[test]
fn passphrase_must_be_typeable_at_startup() {
    assert!(valid(&"a".repeat(128), ""));
    assert!(valid("! #$%&()", ""));
    for invalid in [
        "",
        "seven c",
        " eight c",
        "eight c ",
        "eight\tch",
        "eight éch",
        "eight ~ch",
        &"a".repeat(129),
    ] {
        assert!(!valid(invalid, "~"));
    }
}
