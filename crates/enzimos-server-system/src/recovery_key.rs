//! The recovery key of the encrypted system disk: how it is written, and how an administrator
//! checks or replaces it while the server runs. Keys go to `cryptsetup` through pipes and memory,
//! never through a file, an argument, a log or an operation record.

use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use crate::operation::Refusal;
use crate::storage::encryption::{run_with_memfd_key, run_with_secret_bytes};

const RECOVERY: &str = "systemd-recovery";
pub(crate) const PASSPHRASE: &str = "enzimos-passphrase";

const GROUPS: usize = 6;
const LETTERS: usize = 4;
/// Capital letters and digits that are hard to confuse on paper.
const ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUWXYZ34679";
/// The token field that tells this format from systemd's own, which has none.
const MARK: (&str, &str) = ("enzimos-key", "6x4");
/// systemd's recovery keys, which servers got before: 8 groups of 8 letters.
const SYSTEMD: (usize, &[u8]) = (8, b"cbdefghijklnrtuv");

/// When the key was made and last checked. Holds no part of the key.
pub const DATES: &str = "/var/lib/enzimos-server-system/recovery-key.json";
/// The slot a new key goes to, until the key is marked. A slot left by an
/// interruption is removed with its help.
const ADDING: &str = "/var/lib/enzimos-server-system/recovery-key-slot";
/// How long a new key waits to be confirmed.
const PENDING: Duration = Duration::from_secs(15 * 60);

fn failed(what: &str) -> Refusal {
    Refusal("recovery-key-incomplete", what.into())
}

fn grouped(letters: &[u8], size: usize) -> Zeroizing<String> {
    let mut key = Zeroizing::new(String::with_capacity(letters.len() * 2));
    for (index, letter) in letters.iter().enumerate() {
        if index > 0 && index % size == 0 {
            key.push('-');
        }
        key.push(char::from(*letter));
    }
    key
}

pub fn generate() -> Result<Zeroizing<String>, Refusal> {
    let mut letters = Zeroizing::new(Vec::with_capacity(GROUPS * LETTERS));
    let even = 256 - 256 % ALPHABET.len();
    while letters.len() < GROUPS * LETTERS {
        let mut byte = [0u8; 1];
        getrandom::fill(&mut byte).map_err(|e| Refusal("internal", format!("random key: {e}")))?;
        if usize::from(byte[0]) < even {
            letters.push(ALPHABET[usize::from(byte[0]) % ALPHABET.len()]);
        }
    }
    Ok(grouped(&letters, LETTERS))
}

/// The stored form of a key typed in any case, with or without dashes.
pub fn written(typed: &str) -> Option<Zeroizing<String>> {
    let mut letters = Zeroizing::new(Vec::with_capacity(typed.len()));
    letters.extend(
        typed
            .bytes()
            .filter(|b| *b != b'-' && !b.is_ascii_whitespace()),
    );
    let (alphabet, size) = if letters.len() == GROUPS * LETTERS {
        letters.make_ascii_uppercase();
        (ALPHABET, LETTERS)
    } else if letters.len() == SYSTEMD.0 * SYSTEMD.0 {
        letters.make_ascii_lowercase();
        (SYSTEMD.1, SYSTEMD.0)
    } else {
        return None;
    };
    letters
        .iter()
        .all(|letter| alphabet.contains(letter))
        .then(|| grouped(&letters, size))
}

pub enum Opener<'a> {
    Key(&'a [u8]),
    Tpm,
}

fn header(device: &str) -> Result<Value, Refusal> {
    let text = std::process::Command::new("cryptsetup")
        .args(["luksDump", "--dump-json-metadata", device])
        .output()
        .map_err(|e| Refusal("command-failed", format!("cryptsetup: {e}")))?;
    serde_json::from_slice(&text.stdout)
        .map_err(|_| Refusal("command-failed", "the disk's header is not readable".into()))
}

fn tokens(header: &Value, kind: &str) -> Vec<(String, Vec<String>)> {
    header["tokens"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, token)| token["type"] == kind)
        .map(|(id, token)| {
            let slots = token["keyslots"].as_array().into_iter().flatten();
            let slots = slots.filter_map(Value::as_str).map(str::to_owned);
            (id.clone(), slots.collect())
        })
        .collect()
}

fn opens(device: &str, key: &str, slot: &str) -> bool {
    run_with_secret_bytes(
        "cryptsetup",
        &[
            "open",
            "--test-passphrase",
            "--disable-external-tokens",
            "--key-slot",
            slot,
            "--key-file",
            "-",
            device,
        ],
        key.as_bytes(),
    )
    .is_ok()
}

fn tpm_opens(device: &str) -> bool {
    std::process::Command::new("cryptsetup")
        .args([
            "open",
            "--test-passphrase",
            "--token-only",
            "--token-type",
            "systemd-tpm2",
            device,
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success())
}

fn free_slot(device: &str) -> Result<String, Refusal> {
    let header = header(device)?;
    (0..32)
        .map(|slot| slot.to_string())
        .find(|slot| header["keyslots"].get(slot).is_none())
        .ok_or_else(|| failed("the disk has no free key slot"))
}

/// Adds `key` to the disk and marks its slot. The key has opened the disk before this returns.
pub fn add(device: &str, opener: &Opener<'_>, key: &str) -> Result<(), Refusal> {
    add_to(device, &free_slot(device)?, opener, key, RECOVERY)
}

pub fn add_passphrase(device: &str, opener: &[u8], passphrase: &str) -> Result<(), Refusal> {
    add_to(
        device,
        &free_slot(device)?,
        &Opener::Key(opener),
        passphrase,
        PASSPHRASE,
    )
}

/// Fails with `new-key-kept` if the slot could not be emptied again.
fn add_to(
    device: &str,
    slot: &str,
    opener: &Opener<'_>,
    key: &str,
    kind: &str,
) -> Result<(), Refusal> {
    let add = ["luksAddKey", "--batch-mode", "--new-key-slot", slot];
    let added = match opener {
        Opener::Key(opener) => run_with_memfd_key(
            "cryptsetup",
            &add,
            "--key-file",
            &[device, "-"],
            opener,
            Some(key.as_bytes()),
        ),
        Opener::Tpm => run_with_memfd_key(
            "cryptsetup",
            &[
                &add[..],
                &["--token-only", "--token-type", "systemd-tpm2", device],
            ]
            .concat(),
            "",
            &[],
            key.as_bytes(),
            None,
        ),
    };
    let mut token = json!({"type": kind, "keyslots": [slot]});
    if kind == RECOVERY {
        token[MARK.0] = MARK.1.into();
    }
    let marked = added.is_ok()
        && opens(device, key, slot)
        && run_with_secret_bytes(
            "cryptsetup",
            &["token", "import", "--json-file", "-", device],
            token.to_string().as_bytes(),
        )
        .is_ok();
    if !marked {
        empty(device, slot)?;
        return Err(failed("the disk did not take the new key"));
    }
    Ok(())
}

/// Removes a new key's slot. cryptsetup accepts only a key from another slot
/// as proof, and there is none when the TPM opened the disk.
fn empty(device: &str, slot: &str) -> Result<(), Refusal> {
    let _ = std::process::Command::new("cryptsetup")
        .args(["luksKillSlot", "--batch-mode", device, slot])
        .stdin(std::process::Stdio::null())
        .output();
    match header(device) {
        Ok(header) if header["keyslots"].get(slot).is_none() => Ok(()),
        _ => Err(Refusal(
            "new-key-kept",
            "the new key could not be removed again".into(),
        )),
    }
}

/// Removes the slot that an interrupted replacement left without a mark.
fn remove_leftover(device: &str) -> Result<(), Refusal> {
    let Ok(slot) = std::fs::read_to_string(ADDING) else {
        return Ok(());
    };
    let header = header(device)?;
    let marked = header["tokens"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(_, token)| token["keyslots"].as_array())
        .flatten()
        .any(|used| used == slot.as_str());
    if !marked && header["keyslots"].get(&slot).is_some() {
        empty(device, &slot)?;
    }
    std::fs::remove_file(ADDING).map_err(|e| Refusal("internal", format!("{ADDING}: {e}")))
}

pub fn recover() {
    if !std::path::Path::new(ADDING).exists() {
        return;
    }
    let _waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(device) = crate::boot::system_partition()
        && let Err(e) = remove_leftover(&device)
    {
        tracing::warn!(
            code = e.0,
            "a leftover key slot is still on the system disk"
        );
    }
}

/// Adds a key that replaces others, with a note that outlives a power cut.
fn add_noted(device: &str, opener: &Opener<'_>, key: &str, kind: &str) -> Result<(), Refusal> {
    remove_leftover(device)?;
    let slot = free_slot(device)?;
    let note = std::path::Path::new(ADDING);
    crate::ups::write_private(note, slot.as_bytes(), 0o600)?;
    note.parent()
        .map_or(Ok(()), |dir| std::fs::File::open(dir)?.sync_all())
        .map_err(|e| Refusal("state-write-failed", format!("{ADDING}: {e}")))?;
    let added = add_to(device, &slot, opener, key, kind);
    let _ = remove_leftover(device);
    added
}

fn remove(device: &str, key: &str, slot: &str) -> Result<(), Refusal> {
    run_with_secret_bytes(
        "cryptsetup",
        &[
            "luksKillSlot",
            "--batch-mode",
            "--key-file",
            "-",
            device,
            slot,
        ],
        key.as_bytes(),
    )
    .map(drop)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn made_now() -> String {
    json!({ "made": now() }).to_string()
}

pub fn dates() -> Value {
    std::fs::read_to_string(DATES)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}))
}

fn check(device: &str, typed: &str) -> Result<(), Refusal> {
    let slots = tokens(&header(device)?, RECOVERY);
    let known = written(typed).is_some_and(|key| {
        slots
            .iter()
            .flat_map(|(_, slots)| slots)
            .any(|slot| opens(device, &key, slot))
    });
    known.then_some(()).ok_or_else(|| {
        Refusal(
            "recovery-key-refused",
            "the recovery key does not open the system disk".into(),
        )
    })
}

/// Serialize with recovery-key replacement and prove the recovery slot works
/// independently of the TPM before changing any TPM enrollment.
pub(crate) fn bind_tpm(device: &str, typed: &str, public: &str) -> Result<(), Refusal> {
    let _guard = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    check(device, typed)?;
    let key = written(typed).ok_or_else(|| failed("invalid recovery key"))?;
    let enroll = || {
        run_with_memfd_key(
            "systemd-cryptenroll",
            &[],
            "--unlock-key-file",
            &[
                "--tpm2-device=auto",
                "--tpm2-pcrs=7",
                &format!("--tpm2-public-key={public}"),
                "--tpm2-public-key-pcrs=11",
                "--wipe-slot=tpm2",
                device,
            ],
            key.as_bytes(),
            None,
        )
    };
    enroll()?;
    if !tpm_opens(device) {
        // With identical PCR policy systemd can keep the old chip's token
        // and return success. Only the TPM slots need replacing.
        run_with_memfd_key(
            "systemd-cryptenroll",
            &[],
            "--unlock-key-file",
            &["--wipe-slot=tpm2", device],
            key.as_bytes(),
            None,
        )?;
        enroll()?;
        if !tpm_opens(device) {
            return Err(Refusal(
                "tpm-failed",
                "The security chip could not unlock the disk. Keep your recovery key.".into(),
            ));
        }
    }
    Ok(())
}

fn remove_old(device: &str, key: &str, old: Vec<(String, Vec<String>)>) -> Result<(), Refusal> {
    for (token, slots) in old {
        for slot in slots {
            remove(device, key, &slot)
                .map_err(|_| Refusal("old-key-kept", "the old key still works".into()))?;
        }
        let _ = std::process::Command::new("cryptsetup")
            .args(["token", "remove", "--token-id", &token, device])
            .output();
    }
    Ok(())
}

struct Pending {
    owner: (String, String),
    key: Zeroizing<String>,
    current: Option<Zeroizing<String>>,
    created: Instant,
}

static WAITING: Mutex<Option<Pending>> = Mutex::new(None);

fn drop_expired(waiting: &mut Option<Pending>) {
    waiting.take_if(|p| p.created.elapsed() >= PENDING);
}

/// `check`, `prepare` (makes a new key and returns it once; the disk stays as
/// it is) or `replace` (adds the prepared key, then removes the old ones).
pub fn act(action: &str, params: &Value) -> Result<Value, Refusal> {
    let device = crate::boot::system_partition().ok_or_else(|| {
        Refusal(
            "not-encrypted",
            "the system partition is not encrypted".into(),
        )
    })?;
    let text = |name: &str| params[name].as_str().unwrap_or_default();
    let owner = (text("actor").to_owned(), text("sessionId").to_owned());
    let mut waiting = WAITING.lock().unwrap_or_else(|e| e.into_inner());
    drop_expired(&mut waiting);
    match action {
        "passphrase" => {
            let passphrase = text("passphrase");
            if std::path::Path::new("/dev/tpmrm0").exists()
                || !crate::disk_passphrase::valid(passphrase, &crate::disk_passphrase::installed())
                || passphrase != text("confirmation")
            {
                return Err(Refusal("request-invalid", "disk passphrase".into()));
            }
            check(&device, text("recoveryKey"))?;
            let key = written(text("recoveryKey")).ok_or_else(|| failed("invalid recovery key"))?;
            let old = tokens(&header(&device)?, PASSPHRASE);
            add_noted(
                &device,
                &Opener::Key(key.as_bytes()),
                passphrase,
                PASSPHRASE,
            )?;
            remove_old(&device, &key, old)?;
            Ok(Value::Null)
        }
        "check" => {
            check(&device, text("recoveryKey"))?;
            let mut dates = dates();
            dates["checked"] = json!(now());
            let _ = std::fs::write(DATES, dates.to_string());
            Ok(Value::Null)
        }
        "prepare" => {
            let current = match text("recoveryKey") {
                "" if tpm_opens(&device) => None,
                "" => {
                    return Err(Refusal(
                        "recovery-key-needed",
                        "the TPM does not open the disk, so the current key is needed".into(),
                    ));
                }
                typed => {
                    check(&device, typed)?;
                    written(typed)
                }
            };
            let key = generate()?;
            let shown = json!({ "recoveryKey": key.as_str() });
            *waiting = Some(Pending {
                owner,
                key,
                current,
                created: Instant::now(),
            });
            std::thread::spawn(|| {
                std::thread::sleep(PENDING);
                drop_expired(&mut WAITING.lock().unwrap_or_else(|e| e.into_inner()));
            });
            Ok(shown)
        }
        "replace" => {
            let pending = waiting
                .take_if(|p| p.owner == owner)
                .ok_or_else(|| Refusal("recovery-key-expired", "no new key is waiting".into()))?;
            let last = &pending.key[pending.key.len() - 2 * LETTERS - 1..];
            let typed = text("lastGroups").replace([' ', '-'], "").to_uppercase();
            if !bool::from(typed.as_bytes().ct_eq(last.replace('-', "").as_bytes())) {
                *waiting = Some(pending);
                return Err(Refusal(
                    "recovery-key-mismatch",
                    "the last two groups do not match".into(),
                ));
            }
            let old = tokens(&header(&device)?, RECOVERY);
            let opener = pending
                .current
                .as_ref()
                .map_or(Opener::Tpm, |key| Opener::Key(key.as_bytes()));
            if let Err(refusal) = add_noted(&device, &opener, &pending.key, RECOVERY) {
                *waiting = Some(pending);
                return Err(refusal);
            }
            let _ = std::fs::write(DATES, made_now());
            remove_old(&device, &pending.key, old)?;
            Ok(Value::Null)
        }
        _ => Err(Refusal("request-invalid", "recovery key action".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_read_in_any_case_and_with_or_without_dashes() {
        let key = generate().unwrap();
        assert_eq!(key.split('-').count(), GROUPS);
        let loose = key.replace('-', " ").to_lowercase();
        assert_eq!(written(&loose).unwrap().as_str(), key.as_str());
        let old = ["cbdefghi"; 8].join("-");
        let typed = old.replace('-', "").to_uppercase();
        assert_eq!(written(&typed).unwrap().as_str(), old);
        assert!(written("ABCD-EFGH-JKMN-PQRS-TUWX-YZ3O").is_none());
        assert!(written("ABCD-EFGH").is_none());
    }
}
