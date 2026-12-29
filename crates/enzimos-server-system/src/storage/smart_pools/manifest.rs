//! Deterministic, byte-oriented verification of a fenced subvolume.
//! Include symlink targets, hard-link groups, ACLs and holes. Never follow
//! links or cross a nested subvolume while examining an untrusted tree.
use super::writers::{recent::disks_of, stripes::Stripes};
use super::{Result, invalid, require, unavailable};
use rustix::fs::{Mode, OFlags, ResolveFlags, SeekFrom, openat2, seek};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

// A send stream can set a directory's time before its last child is
// renamed into place. Received subvolumes are immutable. Only the private
// writable clone may have its directory times repaired.
pub(super) enum CopyKind {
    Received,
    Writable,
}

struct DirectoryTimes {
    source: File,
    copy: File,
    kind: CopyKind,
}

fn directory(root: &File, rel: &Path) -> Result<File> {
    let name = if rel.as_os_str().is_empty() {
        Path::new(".")
    } else {
        rel
    };
    openat2(
        root,
        name,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )
    .map(File::from)
    .map_err(unavailable)
}

impl DirectoryTimes {
    fn compared(&self, rel: &Path, m: &fs::Metadata) -> Result<fs::Metadata> {
        let original = directory(&self.source, rel)?
            .metadata()
            .map_err(unavailable)?;
        if matches!(self.kind, CopyKind::Received) {
            return Ok(original);
        }
        let dir = directory(&self.copy, rel)?;
        let current = dir.metadata().map_err(unavailable)?;
        require(
            current.dev() == m.dev() && current.ino() == m.ino(),
            "directory changed",
        )?;
        let modified = original.modified().map_err(unavailable)?;
        if current.modified().map_err(unavailable)? != modified {
            dir.set_modified(modified).map_err(unavailable)?;
        }
        dir.metadata().map_err(unavailable)
    }
}

#[derive(Default)]
struct Walk {
    hash: Sha256,
    directories: Option<DirectoryTimes>,
    links: BTreeMap<u64, Vec<u8>>,
    charge: u64,
    count: u64,
    /// Its files lie across several disks.
    striped: bool,
}
impl Walk {
    fn record(&mut self, bytes: &[u8]) {
        self.hash.update((bytes.len() as u64).to_le_bytes());
        self.hash.update(bytes);
    }
    fn visit(&mut self, path: &Path, rel: &Path, depth: u32) -> Result<()> {
        require(depth <= 128, "nested too deeply")?;
        let m = fs::symlink_metadata(path).map_err(unavailable)?;
        require(
            depth == 0 || m.ino() != 256,
            "nested subvolume needs its own transfer",
        )?;
        self.count += 1;
        let key = rel.as_os_str().as_encoded_bytes();
        self.record(key);
        let compared;
        let time = if m.is_dir()
            && let Some(dirs) = &self.directories
        {
            compared = dirs.compared(rel, &m)?;
            &compared
        } else {
            &m
        };
        for n in [
            m.mode() as u64,
            m.uid() as u64,
            m.gid() as u64,
            time.mtime() as u64,
            time.mtime_nsec() as u64,
        ] {
            self.record(&n.to_le_bytes());
        }
        let mut keys = vec![0u8; 65536];
        let n = rustix::fs::llistxattr(path, keys.as_mut_slice()).map_err(unavailable)?;
        let mut names = keys[..n]
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        names.sort();
        for name in names {
            self.record(name);
            let mut value = vec![0u8; 65536];
            let n = rustix::fs::lgetxattr(path, name, value.as_mut_slice()).map_err(unavailable)?;
            self.record(&value[..n]);
        }
        self.record(&[]);
        self.charge = self
            .charge
            .checked_add(65536)
            .ok_or_else(|| invalid("metadata bound overflow"))?;
        if m.is_dir() {
            let mut children = fs::read_dir(path)
                .map_err(unavailable)?
                .map(|e| e.map(|e| e.file_name()))
                .collect::<std::io::Result<Vec<_>>>()
                .map_err(unavailable)?;
            children.sort();
            for name in children {
                self.visit(&path.join(&name), &rel.join(&name), depth + 1)?;
            }
        } else if m.is_symlink() {
            self.record(
                fs::read_link(path)
                    .map_err(unavailable)?
                    .as_os_str()
                    .as_encoded_bytes(),
            );
        } else {
            require(m.is_file(), "unsupported special file")?;
            self.record(&m.size().to_le_bytes());
            if m.nlink() > 1 {
                let first = self
                    .links
                    .entry(m.ino())
                    .or_insert_with(|| key.to_vec())
                    .clone();
                self.record(&first);
                if first != key {
                    return Ok(());
                }
            } else {
                self.record(key);
            }
            let file = File::options()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(path)
                .map_err(unavailable)?;
            let fd_meta = file.metadata().map_err(unavailable)?;
            require(
                fd_meta.ino() == m.ino() && fd_meta.dev() == m.dev(),
                "file changed",
            )?;
            rustix::fs::fadvise(&file, 0, None, rustix::fs::Advice::DontNeed)
                .map_err(unavailable)?;
            let mut stripes = self.striped.then(|| Stripes::new(&file));
            let mut buf = vec![0u8; 1 << 20];
            let mut pos = 0;
            while pos < m.size() {
                let data = match seek(&file, SeekFrom::Data(pos)) {
                    Err(rustix::io::Errno::NXIO) => break,
                    r => r.map_err(unavailable)?,
                };
                let end = seek(&file, SeekFrom::Hole(data)).map_err(unavailable)?;
                require(
                    pos <= data && data < end && end <= m.size(),
                    "invalid sparse range",
                )?;
                self.record(&data.to_le_bytes());
                self.record(&end.to_le_bytes());
                self.charge = self
                    .charge
                    .checked_add(end - data)
                    .ok_or_else(|| invalid("size overflow"))?;
                let mut at = data;
                while at < end {
                    let len = (end - at).min(buf.len() as u64) as usize;
                    let read = match &mut stripes {
                        Some(stripes) => stripes.read_at(&mut buf[..len], at),
                        None => file.read_at(&mut buf[..len], at),
                    };
                    let n = read.map_err(|_| damaged(rel))?;
                    require(n > 0, "short file read")?;
                    self.hash.update(&buf[..n]);
                    at += n as u64;
                }
                pos = end;
            }
            self.record(&[]);
        }
        Ok(())
    }
}
fn damaged(file: &Path) -> super::Refusal {
    invalid(format!(
        "{} can't be read correctly any more, so the folder was not moved. Check the disks of this pool to see all damaged files.",
        file.display()
    ))
}
pub(super) fn manifest(path: &str) -> Result<(String, u64)> {
    measure(path, None)
}

/// Compare with the original manifest format, including its directory
/// timestamps. File and symlink dates always come from the copy itself.
pub(super) fn copy_matches(
    source: &str,
    path: &str,
    expected: &str,
    kind: CopyKind,
) -> Result<bool> {
    let open = |p: &str| {
        File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(p)
            .map_err(unavailable)
    };
    let dirs = DirectoryTimes {
        source: open(source)?,
        copy: open(path)?,
        kind,
    };
    Ok(measure(path, Some(dirs))?.0 == expected)
}

fn measure(path: &str, directories: Option<DirectoryTimes>) -> Result<(String, u64)> {
    let mut walk = Walk {
        directories,
        striped: disks_of(path).map_or(true, |disks| disks > 1),
        ..Walk::default()
    };
    walk.visit(Path::new(path), Path::new(""), 0)?;
    let total = walk
        .charge
        .checked_add(walk.charge.div_ceil(10))
        .ok_or_else(|| invalid("transfer too large"))?;
    Ok((data_encoding::HEXLOWER.encode(&walk.hash.finalize()), total))
}
#[test]
fn manifest_is_stable_and_does_not_follow_links() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let p = dir.to_str().unwrap();
    fs::write(dir.join("a"), b"before").unwrap();
    fs::hard_link(dir.join("a"), dir.join("b")).unwrap();
    std::os::unix::fs::symlink("/missing", dir.join("link")).unwrap();
    let m = manifest(p).unwrap();
    assert_eq!(manifest(p).unwrap(), m);
    fs::write(dir.join("b"), b"after!").unwrap();
    assert_ne!(manifest(p).unwrap().0, m.0);
}

#[test]
fn only_directory_times_may_differ_on_a_received_tree() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, UNIX_EPOCH};

    let source = tempfile::tempdir().unwrap();
    let dest = tempfile::tempdir().unwrap();
    let old = UNIX_EPOCH + Duration::new(1_600_000_000, 123_456_789);
    let new = old + Duration::from_secs(60);
    for root in [source.path(), dest.path()] {
        fs::create_dir(root.join("nested")).unwrap();
        let file = root.join("nested/file");
        fs::write(&file, b"before").unwrap();
        fs::hard_link(&file, root.join("link")).unwrap();
        File::open(file).unwrap().set_modified(old).unwrap();
        let time = if root == source.path() { old } else { new };
        for dir in [root.to_owned(), root.join("nested")] {
            File::open(dir).unwrap().set_modified(time).unwrap();
        }
    }
    let from = source.path().to_str().unwrap();
    let to = dest.path().to_str().unwrap();
    let expected = manifest(from).unwrap();
    let received = manifest(to).unwrap();
    let matches = |kind| copy_matches(from, to, &expected.0, kind).unwrap();
    assert_ne!(expected, received);
    assert!(matches(CopyKind::Received));
    assert_eq!(manifest(to).unwrap(), received);
    assert!(matches(CopyKind::Writable));
    assert_eq!(manifest(to).unwrap(), expected);

    let dir = dest.path().join("nested");
    let file = dir.join("file");
    let original = fs::metadata(&dir).unwrap().permissions();
    fs::set_permissions(&dir, fs::Permissions::from_mode(original.mode() ^ 0o010)).unwrap();
    File::open(&dir).unwrap().set_modified(new).unwrap();
    assert!(!matches(CopyKind::Received));
    assert!(!matches(CopyKind::Writable));
    fs::set_permissions(&dir, original).unwrap();
    File::open(&file).unwrap().set_modified(new).unwrap();
    assert!(!matches(CopyKind::Received));
    assert!(!matches(CopyKind::Writable));
    fs::write(&file, b"after!").unwrap();
    File::open(&file).unwrap().set_modified(old).unwrap();
    assert!(!matches(CopyKind::Received));
    assert!(!matches(CopyKind::Writable));
}
