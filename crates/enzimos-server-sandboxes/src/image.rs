//! The image sandboxes start from. The installed server package says which
//! version belongs to it, with the digests of its files. They are downloaded
//! once sandboxes are on, and nothing is started from files that differ.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::command::{Refusal, as_nobody};
use crate::store::{Settings, plain, spare_storage};

/// Written by `packaging/sandbox/build`.
pub const PINNED: &str = "/usr/share/enzimos-server/sandbox-image.json";
/// Next to an image's files, so that it can be checked when a newer one is
/// pinned.
const DESCRIPTION: &str = "image.json";
const UNFINISHED: &str = ".new-";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Part {
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Image {
    pub version: String,
    /// The folder with the files, on a web server.
    pub url: String,
    pub image: Part,
    pub kernel: Part,
}

impl Image {
    fn read(path: &Path) -> Result<Self, Refusal> {
        let unreadable = |e: String| Refusal("image-unknown", format!("{}: {e}", path.display()));
        let bytes = std::fs::read(path).map_err(|e| unreadable(e.to_string()))?;
        let image: Self = serde_json::from_slice(&bytes).map_err(|e| unreadable(e.to_string()))?;
        if !plain(&image.version) || !image.url.starts_with("https://") {
            return Err(unreadable("version or address".into()));
        }
        Ok(image)
    }

    fn parts(&self) -> [(&'static str, &Part); 2] {
        [("image.squashfs", &self.image), ("vmlinux", &self.kernel)]
    }

    fn bytes(&self) -> u64 {
        self.image.bytes + self.kernel.bytes
    }

    /// Whether `folder` holds exactly these files.
    fn is_in(&self, folder: &Path) -> bool {
        self.parts().into_iter().all(|(name, part)| {
            let mut check = Check::default();
            File::open(folder.join(name))
                .and_then(|file| check.take(file, part.bytes, |_| Ok(())))
                .is_ok()
                && check.fits(part)
        })
    }
}

/// Counts and digests what passes through.
#[derive(Default)]
struct Check {
    bytes: u64,
    digest: Sha256,
}

impl Check {
    /// Reads to the end, but never more than one byte beyond `most`.
    fn take(
        &mut self,
        from: impl Read,
        most: u64,
        mut each: impl FnMut(&[u8]) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut from = from.take((most + 1).saturating_sub(self.bytes));
        let mut part = vec![0; 1 << 18];
        loop {
            let read = from.read(&mut part)?;
            if read == 0 {
                return Ok(());
            }
            each(&part[..read])?;
            self.digest.update(&part[..read]);
            self.bytes += read as u64;
        }
    }

    fn fits(self, part: &Part) -> bool {
        let digest: String = self
            .digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        self.bytes == part.bytes && digest == part.sha256
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Phase {
    #[default]
    Missing,
    Fetching,
    Ready,
}

/// The pinned image as others see it.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    pub phase: Phase,
    pub fetched_bytes: u64,
    pub bytes: u64,
    /// The code of why the last try failed.
    pub problem: Option<&'static str>,
    /// Where all this is about.
    #[serde(skip)]
    folder: PathBuf,
}

pub struct Images {
    pinned: PathBuf,
    shown: Mutex<Shown>,
    /// Folders whose files were checked since the service started.
    checked: Mutex<BTreeSet<PathBuf>>,
}

impl Images {
    pub fn new(pinned: PathBuf) -> Self {
        Self {
            pinned,
            shown: Mutex::default(),
            checked: Mutex::default(),
        }
    }

    fn shown_mut(&self) -> MutexGuard<'_, Shown> {
        self.shown.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn checked(&self) -> MutexGuard<'_, BTreeSet<PathBuf>> {
        self.checked.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn shown(&self, settings: &Settings) -> Shown {
        let shown = self.shown_mut().clone();
        if shown.folder == settings.folder {
            return shown;
        }
        Shown::default()
    }

    /// The version new sandboxes start from.
    ///
    /// # Errors
    ///
    /// `image-missing` until it is downloaded.
    pub fn current(&self, settings: &Settings) -> Result<String, Refusal> {
        let version = Image::read(&self.pinned)?.version;
        if self.checked().contains(&settings.image(&version)) {
            return Ok(version);
        }
        Err(Refusal(
            "image-missing",
            "the image isn't downloaded yet".into(),
        ))
    }

    /// Makes sure that the files of `version` are the right ones, once while
    /// the service runs.
    ///
    /// # Errors
    ///
    /// `image-damaged` when they aren't.
    pub fn check(&self, settings: &Settings, version: &str) -> Result<(), Refusal> {
        let mut checked = self.checked();
        let folder = settings.image(version);
        if checked.contains(&folder) {
            return Ok(());
        }
        let image = Image::read(&self.pinned)
            .ok()
            .filter(|image| image.version == version)
            .map_or_else(|| Image::read(&folder.join(DESCRIPTION)), Ok)?;
        if image.version != version || !image.is_in(&folder) {
            return Err(Refusal(
                "image-damaged",
                format!("version {version} differs from what was published"),
            ));
        }
        checked.insert(folder);
        Ok(())
    }

    /// Makes sure that the pinned image is there, and downloads it if not.
    ///
    /// # Errors
    ///
    /// When it can't be had now. What was downloaded is kept for the next try.
    pub fn fetch(&self, settings: &Settings) -> Result<(), Refusal> {
        let done = Image::read(&self.pinned).and_then(|image| {
            {
                let mut shown = self.shown_mut();
                shown.bytes = image.bytes();
                shown.problem = None;
                shown.folder.clone_from(&settings.folder);
            }
            let there = settings.image(&image.version);
            if self.check(settings, &image.version).is_err() {
                self.shown_mut().phase = Phase::Fetching;
                self.download(settings, &image, &there)?;
                self.checked().insert(there);
            }
            Ok(())
        });
        let mut shown = self.shown_mut();
        match &done {
            Ok(()) => {
                shown.phase = Phase::Ready;
                shown.fetched_bytes = shown.bytes;
            }
            Err(e) => {
                shown.phase = Phase::Missing;
                shown.problem = Some(e.0);
            }
        }
        done
    }

    fn download(&self, settings: &Settings, image: &Image, there: &Path) -> Result<(), Refusal> {
        let unfinished = settings.image(&format!("{UNFINISHED}{}", image.version));
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&unfinished)?;
        if spare_storage(settings)? < image.bytes() {
            return Err(Refusal(
                "storage-short",
                "not enough space for the image".into(),
            ));
        }
        let mut before = 0;
        for (name, part) in image.parts() {
            let url = format!("{}/{name}", image.url);
            receive(&url, &unfinished.join(name), part, |bytes| {
                self.shown_mut().fetched_bytes = before + bytes;
            })?;
            before += part.bytes;
        }
        let description = unfinished.join(DESCRIPTION);
        std::fs::write(&description, serde_json::to_vec(image).expect("json"))?;
        File::open(description)?.sync_all()?;
        // Damaged files may be in the place. Machines that still use them
        // keep them open.
        remove(there)?;
        std::fs::rename(&unfinished, there)?;
        File::open(settings.image(""))?.sync_all()?;
        Ok(())
    }

    /// Deletes every version that is neither pinned nor in `used`.
    ///
    /// # Errors
    ///
    /// When some of it is still there.
    pub fn tidy(&self, settings: &Settings, used: &BTreeSet<String>) -> Result<(), Refusal> {
        let pinned = Image::read(&self.pinned)?.version;
        for entry in std::fs::read_dir(settings.image(""))? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let version = name.strip_prefix(UNFINISHED).unwrap_or(&name);
            if version != pinned && !used.contains(&*name) {
                self.checked().remove(&settings.image(version));
                remove(&entry.path())?;
            }
        }
        Ok(())
    }
}

fn remove(folder: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(folder) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Downloads one file, going on where an earlier try ended.
fn receive(url: &str, path: &Path, part: &Part, progress: impl Fn(u64)) -> Result<(), Refusal> {
    let mut file = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        // The accounts of the machines read it; the folder is closed to others.
        .mode(0o644)
        .open(path)?;
    let mut check = Check::default();
    check.take(&file, part.bytes, |_| Ok(()))?;
    if check.bytes < part.bytes {
        let range = format!("{}-", check.bytes);
        let mut curl = Command::new("setpriv")
            .args(as_nobody(&["-q", "-sSf", "--noproxy", "*"]))
            .args(["--proto", "=https", "--connect-timeout", "10"])
            .args(["--speed-limit", "1000", "--speed-time", "60"])
            .args(["--range", &range, url])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let from = curl.stdout.take().expect("piped");
        let mut had = check.bytes;
        let received = check.take(from, part.bytes, |bytes| {
            had += bytes.len() as u64;
            progress(had);
            file.write_all(bytes)
        });
        let _ = curl.kill();
        curl.wait()?;
        received?;
        if check.bytes < part.bytes {
            return Err(Refusal(
                "image-unreachable",
                format!("{url} ended after {} bytes", check.bytes),
            ));
        }
    }
    if !check.fits(part) {
        std::fs::remove_file(path)?;
        return Err(Refusal(
            "image-damaged",
            format!("{url} differs from what was published"),
        ));
    }
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_pinned_bytes_are_accepted() {
        let part = Part {
            bytes: 3,
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
        };
        let fits = |bytes: &[u8]| {
            let mut check = Check::default();
            check.take(bytes, part.bytes, |_| Ok(())).unwrap();
            check.fits(&part)
        };
        assert!(fits(b"abc"));
        assert!(!fits(b"abd"));
        assert!(!fits(b"ab"));
        assert!(!fits(b"abcabcabc"));
    }
}
