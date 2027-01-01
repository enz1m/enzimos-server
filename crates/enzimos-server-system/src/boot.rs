//! How the server booted: whether the firmware enforced Secure Boot, the
//! kernel's lockdown mode, and what protects the encrypted system
//! partition's key. Read-only; the API shows it to administrators.

use std::path::Path;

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

/// Whether the firmware enforces Secure Boot. Unlike in [`current`], `None` only means that its
/// answer can't be read; firmware without the variable doesn't enforce anything.
pub fn enforced() -> Option<bool> {
    let variables = || {
        std::fs::read_dir(Path::new(SECURE_BOOT).parent()?)
            .ok()?
            .next()
    };
    answer(std::fs::read(SECURE_BOOT), variables().is_some())
}

fn answer(variable: std::io::Result<Vec<u8>>, others: bool) -> Option<bool> {
    match variable {
        Ok(bytes) => secure_boot(Some(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && others => Some(false),
        Err(_) => None,
    }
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

const ROOT_MAPPING: &str = "enzimos-root";
const SEAL_PENDING: &str = "/var/lib/enzimos-server-system/tpm-seal-pending";
const OWNER_CERTIFICATE: &str = "/etc/enzimos-server/secure-boot/owner.crt";

fn tokens<'a>(metadata: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> + 'a {
    metadata["tokens"]
        .as_object()
        .into_iter()
        .flat_map(|tokens| tokens.values())
        .filter(move |token| token["type"] == kind)
}

fn numbers(value: &Value) -> Vec<u64> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default()
}

/// What the TPM unlocks, from LUKS2 metadata (`cryptsetup luksDump
/// --dump-json-metadata`): `sealed` when bound to the boot chain (PCR 7) and
/// this server's signed kernel images (PCR 11), `first-start` while only the
/// signed images bind it, `custom` for anything else, `none` without a TPM key.
pub fn tpm_unlock(metadata: &Value, pending: bool) -> &'static str {
    let mut found = false;
    for token in tokens(metadata, "systemd-tpm2") {
        found = true;
        let pcrs = numbers(&token["tpm2-pcrs"]);
        let signed = numbers(&token["tpm2_pubkey_pcrs"]);
        if pcrs.contains(&7) && signed.contains(&11) {
            return "sealed";
        }
    }
    match (found, pending) {
        (false, _) => "none",
        (true, true) => "first-start",
        (true, false) => "custom",
    }
}

/// Whether the partition has a recovery key.
pub fn recovery_key(metadata: &Value) -> bool {
    tokens(metadata, "systemd-recovery").next().is_some()
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The encrypted system partition behind `enzimos-root`, if any.
pub(crate) fn system_partition() -> Option<String> {
    let status = output("cryptsetup", &["status", ROOT_MAPPING])?;
    status.lines().find_map(|line| {
        let line = line.trim();
        line.strip_prefix("device:").map(|d| d.trim().to_owned())
    })
}

/// The owner certificate's SHA-1 fingerprint, as the MOK manager shows it.
fn owner_fingerprint() -> Option<String> {
    let out = output(
        "openssl",
        &[
            "x509",
            "-noout",
            "-fingerprint",
            "-sha1",
            "-in",
            OWNER_CERTIFICATE,
        ],
    )?;
    out.trim().split_once('=').map(|(_, f)| f.to_owned())
}

const PCR_PUBLIC_KEY: &str = "/etc/enzimos-server/secure-boot/pcr-public.pem";

/// Binds the TPM key of the system partition to this start's boot chain (PCR 7) and to this
/// server's signed kernel images (PCR 11), replacing the previous TPM key. Unlocked with the
/// recovery key, which only the owner has: a changed boot chain is accepted only on the owner's
/// word. Used after the server asked for its recovery key at start, such as after turning on
/// Secure Boot or a firmware update.
pub fn bind_tpm(recovery_key: &str) -> Result<(), Refusal> {
    let device = system_partition().ok_or_else(|| {
        Refusal(
            "not-encrypted",
            "the system partition is not encrypted".into(),
        )
    })?;
    if !std::path::Path::new("/dev/tpmrm0").exists() {
        return Err(Refusal("no-tpm", "this server has no TPM".into()));
    }
    crate::recovery_key::bind_tpm(&device, recovery_key, PCR_PUBLIC_KEY)?;
    let _ = std::fs::remove_file(SEAL_PENDING);
    Ok(())
}

/// `boot-security`: Secure Boot, lockdown, disk encryption and TPM unlock;
/// each null when unknown.
pub struct BootSecurity;

impl Query for BootSecurity {
    fn name(&self) -> &'static str {
        "boot-security"
    }

    fn run(&self, _params: &Value) -> Result<Value, Refusal> {
        let (secure, mode) = current();
        let metadata = system_partition()
            .and_then(|device| output("cryptsetup", &["luksDump", "--dump-json-metadata", &device]))
            .and_then(|text| serde_json::from_str::<Value>(&text).ok());
        let pending = std::path::Path::new(SEAL_PENDING).exists();
        let dates = crate::recovery_key::dates();
        Ok(serde_json::json!({
            "secureBoot": secure,
            "lockdown": mode,
            "encryption": metadata.as_ref().map(|_| "luks2"),
            "tpm": std::path::Path::new("/dev/tpmrm0").exists(),
            "tpmUnlock": metadata.as_ref().map(|m| tpm_unlock(m, pending)),
            "unavailable": metadata.as_ref().map(|_| crate::disk_passphrase::installed()).unwrap_or_default(),
            "passphrase": metadata.as_ref().map(|m| tokens(m, crate::recovery_key::PASSPHRASE).any(|t| t["keyslots"].as_array().is_some_and(|slots| !slots.is_empty()))),
            "recoveryKey": metadata.as_ref().map(recovery_key),
            "recoveryKeyMade": dates["made"],
            "recoveryKeyChecked": dates["checked"],
            "ownerCertificateSha1": owner_fingerprint(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secure_boot_that_cannot_be_read_is_not_off() {
        let error = |kind| Err(std::io::Error::from(kind));
        assert_eq!(answer(Ok(vec![6, 0, 0, 0, 1]), true), Some(true));
        assert_eq!(answer(Ok(vec![6, 0, 0, 0, 0]), true), Some(false));
        assert_eq!(answer(Ok(vec![]), true), None);
        assert_eq!(
            answer(error(std::io::ErrorKind::NotFound), true),
            Some(false)
        );
        assert_eq!(answer(error(std::io::ErrorKind::NotFound), false), None);
        assert_eq!(answer(error(std::io::ErrorKind::Other), true), None);
    }

    #[test]
    fn what_root_signs_and_seals_is_kept_where_only_root_writes() {
        let preset = include_str!("../../../packaging/secure-boot/linux.preset");
        let hook = include_str!("../../../packaging/secure-boot/enzimos-server-sign-uki");
        let script = include_str!("../../../packaging/secure-boot/enzimos-server-secure-boot");
        let unit = include_str!("../../../packaging/secure-boot/enzimos-server-tpm-seal.service");
        let initramfs = crate::update::INITRAMFS;
        for path in [initramfs, SEAL_PENDING] {
            assert!(path.starts_with("/var/lib/enzimos-server-system/"));
        }
        assert!(preset.contains(&format!("default_image=\"{initramfs}\"")));
        assert!(hook.contains(&format!("${{2:-}} == {initramfs} ]]")));
        assert!(script.contains(&format!("\npending={SEAL_PENDING}\n")));
        assert!(unit.contains(&format!("ConditionPathExists={SEAL_PENDING}\n")));
    }

    #[test]
    fn the_tpm_key_is_described_by_what_it_is_bound_to() {
        let metadata = |pcrs: &str, signed: &str| -> Value {
            serde_json::from_str(&format!(
                r#"{{"tokens": {{"0": {{"type": "systemd-recovery", "keyslots": ["1"]}},
                    "1": {{"type": "systemd-tpm2", "keyslots": ["2"], "tpm2-pcrs": {pcrs}, "tpm2_pubkey_pcrs": {signed}}}}}}}"#
            ))
            .unwrap()
        };
        assert_eq!(tpm_unlock(&metadata("[7]", "[11]"), false), "sealed");
        assert_eq!(tpm_unlock(&metadata("[]", "[11]"), true), "first-start");
        assert_eq!(tpm_unlock(&metadata("[0, 7]", "[]"), false), "custom");
        assert_eq!(
            tpm_unlock(&serde_json::json!({"tokens": {}}), false),
            "none"
        );
        assert!(recovery_key(&metadata("[7]", "[11]")));
        assert!(!recovery_key(&serde_json::json!({"tokens": {}})));
    }
}
