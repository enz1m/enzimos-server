//! How the server booted: whether the firmware enforced Secure Boot and the
//! kernel's lockdown mode. Read-only; the API shows it to administrators.

use serde_json::Value;

use crate::operation::Refusal;
use crate::query::Query;

const SECURE_BOOT: &str =
    "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
const LOCKDOWN: &str = "/sys/kernel/security/lockdown";

/// The `SecureBoot` variable: four attribute bytes, then 1 when it is on.
/// `None` without the variable (a BIOS boot, or firmware without Secure Boot).
pub fn secure_boot(variable: Option<&[u8]>) -> Option<bool> {
    variable
        .and_then(|bytes| bytes.get(4))
        .map(|value| *value == 1)
}

/// The bracketed mode in `none [integrity] confidentiality`.
pub fn lockdown(text: &str) -> Option<String> {
    text.split_whitespace()
        .find_map(|word| word.strip_prefix('[')?.strip_suffix(']'))
        .map(str::to_owned)
}

/// This boot: whether Secure Boot is on, and the lockdown mode.
pub fn current() -> (Option<bool>, Option<String>) {
    let variable = std::fs::read(SECURE_BOOT).ok();
    let mode = std::fs::read_to_string(LOCKDOWN).ok();
    (
        secure_boot(variable.as_deref()),
        mode.as_deref().and_then(lockdown),
    )
}

/// One line for people: `Secure Boot: on · kernel lockdown: integrity`.
pub fn describe(secure: Option<bool>, lockdown: Option<&str>) -> String {
    let secure = match secure {
        Some(true) => "on",
        Some(false) => "off",
        None => "not available",
    };
    format!(
        "Secure Boot: {secure} · kernel lockdown: {}",
        lockdown.unwrap_or("unknown")
    )
}

/// `boot-security`: `{secureBoot, lockdown}`, each null when unknown.
pub struct BootSecurity;

impl Query for BootSecurity {
    fn name(&self) -> &'static str {
        "boot-security"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let (secure, mode) = current();
        Ok(serde_json::json!({ "secureBoot": secure, "lockdown": mode }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_boot_reads_the_byte_after_the_attributes() {
        assert_eq!(secure_boot(Some(&[6, 0, 0, 0, 1])), Some(true));
        assert_eq!(secure_boot(Some(&[6, 0, 0, 0, 0])), Some(false));
        assert_eq!(secure_boot(Some(&[6, 0, 0, 0])), None);
        assert_eq!(secure_boot(None), None);
    }

    #[test]
    fn the_description_names_both() {
        assert_eq!(
            describe(Some(true), Some("integrity")),
            "Secure Boot: on · kernel lockdown: integrity"
        );
        assert_eq!(
            describe(None, None),
            "Secure Boot: not available · kernel lockdown: unknown"
        );
    }

    #[test]
    fn lockdown_is_the_selected_mode() {
        assert_eq!(
            lockdown("none [integrity] confidentiality\n").as_deref(),
            Some("integrity")
        );
        assert_eq!(
            lockdown("[none] integrity confidentiality\n").as_deref(),
            Some("none")
        );
        assert_eq!(lockdown(""), None);
    }
}
