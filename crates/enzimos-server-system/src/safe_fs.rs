//! Writes as root into folders other accounts can change (app data, shares,
//! the device backups folder): every path is resolved without symlinks,
//! beneath a folder opened the same way, and owners and modes change on the
//! open file, never by name.

use std::io;
use std::os::fd::OwnedFd;
use std::path::{Component, Path};

use nix::fcntl::{OFlag, OpenHow, ResolveFlag};
use nix::sys::stat::Mode;

fn how(flags: OFlag, mode: u32) -> OpenHow {
    OpenHow::new()
        .flags(flags | OFlag::O_CLOEXEC)
        .mode(Mode::from_bits_truncate(mode))
        .resolve(
            ResolveFlag::RESOLVE_BENEATH
                | ResolveFlag::RESOLVE_NO_SYMLINKS
                | ResolveFlag::RESOLVE_NO_MAGICLINKS,
        )
}

fn names(rel: &Path) -> io::Result<Vec<&std::ffi::OsStr>> {
    rel.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| match c {
            Component::Normal(name) => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} leaves its folder", rel.display()),
            )),
        })
        .collect()
}

/// Opens an absolute folder with no symlink anywhere on its path.
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let root = nix::fcntl::open(
        "/",
        OFlag::O_DIRECTORY | OFlag::O_RDONLY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )?;
    let rel = path.strip_prefix("/").map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not absolute", path.display()),
        )
    })?;
    let rel = if rel.as_os_str().is_empty() {
        Path::new(".")
    } else {
        rel
    };
    Ok(nix::fcntl::openat2(
        &root,
        rel,
        how(OFlag::O_DIRECTORY | OFlag::O_RDONLY, 0),
    )?)
}

/// Opens an existing relative directory `rel` beneath `base` without following
/// any symlink or magic link, refusing non-directories and escapes.
pub fn open_dir_beneath(base: &OwnedFd, rel: &Path) -> io::Result<OwnedFd> {
    let parts = names(rel)?;
    let mut current = nix::fcntl::openat2(base, ".", how(OFlag::O_DIRECTORY | OFlag::O_RDONLY, 0))?;
    for name in parts {
        current =
            nix::fcntl::openat2(&current, name, how(OFlag::O_DIRECTORY | OFlag::O_RDONLY, 0))?;
    }
    Ok(current)
}

/// The folder that holds `rel` beneath `base`, and the file's name in it.
fn parent<'a>(base: &OwnedFd, rel: &'a Path) -> io::Result<(OwnedFd, &'a std::ffi::OsStr)> {
    let mut parts = names(rel)?;
    let name = parts.pop().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "a file name is missing".to_owned(),
        )
    })?;
    let dir = open_dir_beneath(base, &parts.iter().collect::<std::path::PathBuf>())?;
    Ok((dir, name))
}

/// Opens the regular file `rel` beneath `base` to read it, never through a link.
pub fn open_file_beneath(base: &OwnedFd, rel: &Path) -> io::Result<std::fs::File> {
    let (dir, name) = parent(base, rel)?;
    // Without O_NONBLOCK, opening a pipe someone put there would wait forever.
    let file = std::fs::File::from(nix::fcntl::openat2(
        &dir,
        name,
        how(OFlag::O_RDONLY | OFlag::O_NONBLOCK, 0),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is not a regular file", rel.display()),
        ));
    }
    Ok(file)
}

/// Whatever is called `name` in `dir`, opened only to look at it or to change
/// its permissions; never through a link.
pub fn handle(dir: &OwnedFd, name: &std::ffi::OsStr) -> io::Result<OwnedFd> {
    Ok(nix::fcntl::openat2(dir, name, how(OFlag::O_PATH, 0))?)
}

/// [`handle`] for what is at `rel` beneath `base`.
pub fn handle_beneath(base: &OwnedFd, rel: &Path) -> io::Result<OwnedFd> {
    let (dir, name) = parent(base, rel)?;
    handle(&dir, name)
}

/// What is at `rel` beneath `base`; of a link, the link itself.
pub fn entry_beneath(base: &OwnedFd, rel: &Path) -> io::Result<rustix::fs::Stat> {
    let (dir, name) = parent(base, rel)?;
    Ok(rustix::fs::statat(
        &dir,
        name,
        rustix::fs::AtFlags::SYMLINK_NOFOLLOW,
    )?)
}

/// Removes the file `rel` beneath `base`; a link itself, never its target.
pub fn remove_file_beneath(base: &OwnedFd, rel: &Path) -> io::Result<()> {
    let (dir, name) = parent(base, rel)?;
    Ok(nix::unistd::unlinkat(
        &dir,
        name,
        nix::unistd::UnlinkatFlags::NoRemoveDir,
    )?)
}

/// The folder `rel` beneath `base`, made where missing (with `mode`), each
/// step opened without following a symlink.
pub fn ensure_dirs(base: &OwnedFd, rel: &Path, mode: u32) -> io::Result<OwnedFd> {
    let mut current = nix::fcntl::openat2(base, ".", how(OFlag::O_DIRECTORY | OFlag::O_RDONLY, 0))?;
    for name in names(rel)? {
        match nix::sys::stat::mkdirat(&current, name, Mode::from_bits_truncate(mode)) {
            Ok(()) | Err(nix::errno::Errno::EEXIST) => {}
            Err(e) => return Err(e.into()),
        }
        current =
            nix::fcntl::openat2(&current, name, how(OFlag::O_DIRECTORY | OFlag::O_RDONLY, 0))?;
    }
    Ok(current)
}

/// Gives an open file or folder its owner and mode.
pub fn own(fd: &OwnedFd, uid: u32, gid: u32, mode: u32) -> io::Result<()> {
    nix::unistd::fchown(
        fd,
        Some(nix::unistd::Uid::from_raw(uid)),
        Some(nix::unistd::Gid::from_raw(gid)),
    )?;
    nix::sys::stat::fchmod(fd, Mode::from_bits_truncate(mode))?;
    Ok(())
}

/// A new, empty file `name` in `dir`, replacing whatever had that name
/// (never writing through it).
pub fn replace_file(dir: &OwnedFd, name: &str, mode: u32) -> io::Result<OwnedFd> {
    if names(Path::new(name))?.len() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{name} is not a plain name"),
        ));
    }
    match nix::unistd::unlinkat(dir, name, nix::unistd::UnlinkatFlags::NoRemoveDir) {
        Ok(()) | Err(nix::errno::Errno::ENOENT) => {}
        Err(e) => return Err(e.into()),
    }
    Ok(nix::fcntl::openat2(
        dir,
        name,
        how(OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL, mode),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_nowhere() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("sentinel"), "untouched").unwrap();
        // A data folder replaced by a link to somewhere else.
        std::os::unix::fs::symlink(outside.path(), base.path().join("data")).unwrap();
        let dir = open_dir(base.path()).unwrap();
        assert!(ensure_dirs(&dir, Path::new("data/db"), 0o2770).is_err());
        assert!(!outside.path().join("db").exists());
        assert!(open_dir(&base.path().join("data")).is_err());
        assert!(ensure_dirs(&dir, Path::new("../x"), 0o700).is_err());
        // A marker that is a link to a file elsewhere is replaced, not written.
        std::os::unix::fs::symlink(outside.path().join("sentinel"), base.path().join("marker"))
            .unwrap();
        replace_file(&dir, "marker", 0o600).unwrap();
        assert_eq!(
            std::fs::read_to_string(outside.path().join("sentinel")).unwrap(),
            "untouched"
        );
        assert!(
            base.path()
                .join("marker")
                .symlink_metadata()
                .unwrap()
                .is_file()
        );
        // Files are neither opened nor removed through a link in their path.
        let file = Path::new("data/sentinel");
        assert!(open_file_beneath(&dir, file).is_err());
        assert!(remove_file_beneath(&dir, file).is_err());
        assert!(open_file_beneath(&dir, Path::new("../sentinel")).is_err());
        assert!(outside.path().join("sentinel").exists());
        assert!(open_file_beneath(&dir, Path::new("marker")).is_ok());
        remove_file_beneath(&dir, Path::new("marker")).unwrap();
        assert!(!base.path().join("marker").exists());
        // Ordinary folders are made.
        let made = ensure_dirs(&dir, Path::new("app/config/x"), 0o2770).unwrap();
        drop(made);
        assert!(base.path().join("app/config/x").is_dir());
    }
}
