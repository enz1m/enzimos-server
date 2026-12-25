//! Applying boot options (kernel parameters, devices bound to vfio-pci at
//! boot) without risking a server that no longer starts.
//!
//! The current kernel image is first copied, as built from the current
//! command line and initramfs, to a fallback image that sorts below the
//! normal one (`IMAGE_VERSION` 1.5). The new image then goes into the boot
//! menu like an update's: counted, with three tries. If it starts and the
//! dashboard answers, systemd marks it good and the fallback is removed.
//! If it fails three times, the firmware starts the fallback, and the root
//! service puts the previous files back and builds the normal image from
//! them. Nothing here runs while a system update waits for its restart or
//! is being undone, and an update or a return to its restore point waits
//! for a pending boot change.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::operation::Refusal;
use crate::storage::run;
use crate::update;

pub const STATE_DIR: &str = "/var/lib/enzimos-server-system/vms/boot";
pub const FALLBACK_IMAGE: &str = "enzimos-server-fallback.efi";
const SECURE_BOOT_DIR: &str = "/etc/enzimos-server/secure-boot";
/// The boot loader's record of the entry it started.
const LOADER_ENTRY: &str =
    "/sys/firmware/efi/efivars/LoaderEntrySelected-4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";

/// The files a boot change writes, as they were before it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Files {
    pub cmdline: String,
    pub udev: Option<String>,
    #[serde(default)]
    pub sriov_udev: Option<String>,
    pub mkinitcpio: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    /// Files and images are changing; an interruption here is undone.
    Preparing,
    /// The new image waits in the menu with three tries.
    Trial,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Journal {
    pub phase: Phase,
    pub previous: Files,
}

fn journal_path() -> String {
    format!("{STATE_DIR}/journal.json")
}

fn reverted_path() -> String {
    format!("{STATE_DIR}/reverted.json")
}

pub fn journal() -> Option<Journal> {
    std::fs::read(journal_path())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
}

fn write_journal(j: &Journal) -> Result<(), Refusal> {
    std::fs::create_dir_all(STATE_DIR).map_err(|e| Refusal("state-write-failed", e.to_string()))?;
    super::write_private(
        &journal_path(),
        &serde_json::to_vec_pretty(j).expect("journal"),
    )
}

/// Main kernel images in the boot menu with tries left or used up: an
/// update's or a boot change's trial.
fn counted_images() -> Vec<String> {
    std::fs::read_dir(update::ESP_LINUX)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| update::is_main_image(n) && n != "enzimos-server.efi")
                .collect()
        })
        .unwrap_or_default()
}

const NO_BOOT_PARTITION: &str = "The server started without its boot partition, so nothing about its start can change now. Restart the server, then try again.";

/// The server also starts without its boot partition. `/boot` is an empty
/// folder of the system then.
fn boot_partition() -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path| std::fs::metadata(path).map(|m| m.dev()).ok();
    device("/boot") != device("/")
}

/// Why boot options cannot change now, if they cannot.
pub fn locked() -> Option<String> {
    if !boot_partition() {
        return Some(NO_BOOT_PARTITION.into());
    }
    let update_journal: Option<update::Journal> =
        std::fs::read(format!("{}/journal.json", update::STATE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
    if update_journal.is_some_and(|j| j.phase != update::Phase::Done)
        || Path::new(update::TRIAL_FLAG).exists()
    {
        return Some("A system update is in progress or waits for its restart. Restart first, then change boot options.".into());
    }
    if update::current_subvolume().as_deref() == Some("@restore") {
        return Some(
            "The server runs from its restore point. Finish returning to it first.".into(),
        );
    }
    if journal().is_some() {
        return Some("A change of boot options waits for the server to restart.".into());
    }
    if !counted_images().is_empty() {
        return Some(
            "A new kernel image is waiting to be tried at the next start. Restart first.".into(),
        );
    }
    None
}

/// For system updates and returns to the restore point: refused while a
/// boot change waits for its restart, so the two never replace each other's
/// images, and without the boot partition they are on.
pub fn refuse_while_pending() -> Result<(), Refusal> {
    if !boot_partition() {
        return Err(Refusal("boot-partition-missing", NO_BOOT_PARTITION.into()));
    }
    if journal().is_some() {
        return Err(Refusal(
            "boot-change-pending",
            "a change of boot options waits for the server to restart; restart first".into(),
        ));
    }
    Ok(())
}

/// The keys every signed image needs: the owner key and the TPM policy key.
pub fn require_keys() -> Result<(), Refusal> {
    for f in [
        "owner.key",
        "owner.crt",
        "pcr-private.pem",
        "pcr-public.pem",
    ] {
        if !Path::new(SECURE_BOOT_DIR).join(f).is_file() {
            return Err(Refusal(
                "secure-boot-keys-missing",
                format!("this server's {f} is missing, so a new kernel image could not be signed"),
            ));
        }
    }
    Ok(())
}

pub fn read_files() -> Files {
    let read = |p: &str| std::fs::read_to_string(p).ok();
    Files {
        cmdline: read(enzimos_server_vms::bootopts::CMDLINE).unwrap_or_default(),
        udev: read(enzimos_server_vms::bootopts::UDEV_RULES),
        sriov_udev: read(enzimos_server_vms::bootopts::SRIOV_UDEV_RULES),
        mkinitcpio: read(enzimos_server_vms::bootopts::MKINITCPIO_CONF),
    }
}

fn put(path: &str, contents: Option<&str>) -> Result<(), Refusal> {
    let fail = |e: std::io::Error| Refusal("state-write-failed", format!("{path}: {e}"));
    match contents {
        Some(text) => {
            if let Some(dir) = Path::new(path).parent() {
                std::fs::create_dir_all(dir).map_err(fail)?;
            }
            let tmp = format!("{path}.new");
            std::fs::write(&tmp, text).map_err(fail)?;
            std::fs::File::open(&tmp)
                .and_then(|f| f.sync_all())
                .map_err(fail)?;
            std::fs::rename(&tmp, path).map_err(fail)
        }
        None => match std::fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(fail(e)),
            _ => Ok(()),
        },
    }
}

fn write_files(f: &Files) -> Result<(), Refusal> {
    put(enzimos_server_vms::bootopts::CMDLINE, Some(&f.cmdline))?;
    put(enzimos_server_vms::bootopts::UDEV_RULES, f.udev.as_deref())?;
    put(
        enzimos_server_vms::bootopts::SRIOV_UDEV_RULES,
        f.sriov_udev.as_deref(),
    )?;
    put(
        enzimos_server_vms::bootopts::MKINITCPIO_CONF,
        f.mkinitcpio.as_deref(),
    )
}

fn secure_boot(args: &[&str]) -> Result<(), Refusal> {
    run("boot-update-failed", update::SECURE_BOOT, args).map(|_| ())
}

fn remove_image(name: &str) {
    let _ = std::fs::remove_file(Path::new(update::ESP_LINUX).join(name));
}

/// Writes `next` and puts the image built from it in the menu as a trial,
/// keeping a fallback image of the current configuration.
pub fn apply(next: &Files, progress: &dyn Fn(&str)) -> Result<(), Refusal> {
    if let Some(why) = locked() {
        return Err(Refusal("update-pending", why));
    }
    require_keys()?;
    let previous = read_files();
    write_journal(&Journal {
        phase: Phase::Preparing,
        previous: previous.clone(),
    })?;
    let _ = std::fs::remove_file(reverted_path());
    let result = (|| {
        progress("signing");
        let kernel = update::tree_kernel()?;
        secure_boot(&["fallback-uki", &kernel, update::INITRAMFS])?;
        progress("writing");
        write_files(next)?;
        put(update::TRIAL_FLAG, Some(""))?;
        let built = run("boot-update-failed", "mkinitcpio", &["-P"]);
        let _ = std::fs::remove_file(update::TRIAL_FLAG);
        built?;
        run("boot-update-failed", "sync", &[])?;
        secure_boot(&["trial"])
    })();
    match result {
        Ok(()) => write_journal(&Journal {
            phase: Phase::Trial,
            previous,
        }),
        Err(e) => {
            let _ = undo(&previous);
            Err(e)
        }
    }
}

/// Puts the previous files back and rebuilds the normal image from them.
/// The fallback image and the journal stay until both worked, so a failed
/// undo is tried again at the next start and the fallback still boots.
fn undo(previous: &Files) -> Result<(), Refusal> {
    let _ = std::fs::remove_file(update::TRIAL_FLAG);
    let _ = std::fs::remove_file(update::STAGED_IMAGE);
    let done = undo_with(
        previous,
        &write_files,
        &|| {
            run("boot-update-failed", "mkinitcpio", &["-P"])
                .and_then(|_| run("boot-update-failed", "sync", &[]))
                .map(|_| ())
        },
        &|| {
            remove_image(FALLBACK_IMAGE);
            let _ = run("internal", "sync", &[]);
            let _ = std::fs::remove_file(journal_path());
        },
    );
    if let Err(e) = &done {
        tracing::error!(%e, "cannot return to the previous boot options; the fallback image stays");
    }
    done
}

fn undo_with(
    previous: &Files,
    write: &dyn Fn(&Files) -> Result<(), Refusal>,
    rebuild: &dyn Fn() -> Result<(), Refusal>,
    release: &dyn Fn(),
) -> Result<(), Refusal> {
    write(previous)?;
    rebuild()?;
    release();
    Ok(())
}

/// The boot loader entry this start came from.
fn selected_entry() -> String {
    std::fs::read(LOADER_ENTRY)
        .map(|b| decode_entry(&b))
        .unwrap_or_default()
}

/// An EFI variable's UTF-16 string after its four attribute bytes.
pub fn decode_entry(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .get(4..)
        .unwrap_or_default()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .take_while(|u| *u != 0)
        .collect();
    String::from_utf16_lossy(&units)
}

/// On the service's start: finish or undo a boot change.
pub fn finish_at_start() {
    let Some(j) = journal() else { return };
    match j.phase {
        Phase::Preparing => {
            tracing::warn!("a change of boot options was interrupted; undoing it");
            let _ = undo(&j.previous);
        }
        Phase::Trial if selected_entry().contains("fallback") => {
            tracing::warn!("the new boot options did not start; returning to the previous ones");
            let message: &[u8] = if undo(&j.previous).is_ok() {
                br#"{"message":"The last change of boot options did not start three times in a row, so the server returned to the boot options before it."}"#
            } else {
                br#"{"message":"The last change of boot options did not start, and the server could not rebuild its previous kernel image yet. It runs from the previous image and tries again at the next start."}"#
            };
            let _ = super::write_private(&reverted_path(), message);
        }
        Phase::Trial => {
            // Marked good once the dashboard answers (boot-complete.target);
            // until then the trial may still fail and fall back.
            for _ in 0..90 {
                let blessed = counted_images().is_empty()
                    && Path::new(update::ESP_LINUX)
                        .join("enzimos-server.efi")
                        .exists();
                if blessed {
                    remove_image(FALLBACK_IMAGE);
                    let _ = run("internal", "sync", &[]);
                    let _ = std::fs::remove_file(journal_path());
                    tracing::info!("the new boot options started; the fallback image is removed");
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(20));
            }
        }
    }
}

/// The notice about a boot change that was undone, if any.
pub fn reverted() -> Option<String> {
    let b = std::fs::read(reverted_path()).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&b).ok()?;
    v["message"].as_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fallback_stays_until_the_previous_options_are_back() {
        use std::cell::Cell;
        let previous = Files {
            cmdline: "root=x".into(),
            udev: None,
            sriov_udev: None,
            mkinitcpio: None,
        };
        let fail = || Err(Refusal("boot-update-failed", "x".into()));
        let released = Cell::new(false);
        let release = || released.set(true);
        assert!(undo_with(&previous, &|_| fail(), &|| Ok(()), &release).is_err());
        assert!(!released.get(), "the files could not be written back");
        assert!(undo_with(&previous, &|_| Ok(()), &fail, &release).is_err());
        assert!(!released.get(), "the image could not be rebuilt");
        assert!(undo_with(&previous, &|_| Ok(()), &|| Ok(()), &release).is_ok());
        assert!(released.get());
    }
}
