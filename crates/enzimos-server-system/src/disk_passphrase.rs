//! Characters that the selected keyboard produces both in the installer and at startup.

use xkbcommon::xkb;

pub fn valid(value: &str, unavailable: &str) -> bool {
    (1..=128).contains(&value.len())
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
    let mut tables = tables.as_chunks::<256>().0.iter();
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
    for (mask, &exists) in present[..4].iter().enumerate() {
        if exists == 0 {
            continue;
        }
        let table = tables.next()?;
        let mut state = xkb::State::new(&map);
        // XKB numbers evdev keys from 8. Compare Shift and right Alt on the typing keys only.
        for (bit, code) in [(1, 42), (2, 100)] {
            if mask & bit != 0 {
                state.update_key(xkb::Keycode::new(code + 8), xkb::KeyDirection::Down);
            }
        }
        for code in (2..=53).chain([57, 86, 89, 124]) {
            let symbol = u16::from_ne_bytes([table[2 * code], table[2 * code + 1]]);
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
    assert!(valid("! #$%&", ""));
    for invalid in ["", " a", "a ", "a\tb", "é", "~", &"a".repeat(129)] {
        assert!(!valid(invalid, "~"));
    }
}
