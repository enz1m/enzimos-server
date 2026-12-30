//! A VFS interface number alone does not pin the layout or the exports.
//! Refuse a mixed installation and require a service restart after upgrades.
use super::super::{Result, linux::command, require, unavailable};
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;
use std::sync::OnceLock;

const SMB: &str = "/usr/bin/smbd";
const BASE: &str = "/usr/lib/samba/libsmbd-base-private-samba.so";
const FILTER: &str = "/usr/lib/samba/vfs/enzim_smart.so";
const DIGEST: &str = "45dedbc151a7fbe053eb2d193d078b2ec189d5051a5fa30def3ce7a7012e9ce2";
const PIN: &str = "samba 2:4.25.4-1\nsmbclient 2:4.25.4-1\nenzimos-smart-vfs 4.25.4-16\n";

#[derive(PartialEq, Eq)]
struct FileId(u64, u64, i64, i64);
type Files = [FileId; 3];

fn identity(path: &str) -> Result<FileId> {
    let m = std::fs::symlink_metadata(path).map_err(unavailable)?;
    require(
        m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0,
        "unsafe Samba installation",
    )?;
    Ok(FileId(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

fn files() -> Result<Files> {
    Ok([identity(SMB)?, identity(BASE)?, identity(FILTER)?])
}

fn verify() -> Result<Files> {
    let before = files()?;
    let installed = command("pacman", &["-Q", "samba", "smbclient", "enzimos-smart-vfs"])?;
    let list = |packages: &str| packages.trim().replace('\n', ", ");
    require(
        installed == PIN,
        &format!("needs {}, installed {}", list(PIN), list(&installed)),
    )?;
    for (path, owner) in [
        (SMB, "samba"),
        (BASE, "smbclient"),
        (FILTER, "enzimos-smart-vfs"),
    ] {
        require(
            command("pacman", &["-Qqo", path])?.trim() == owner,
            "wrong Samba package owner",
        )?;
    }
    let digest = Sha256::digest(std::fs::read(BASE).map_err(unavailable)?);
    require(
        format!("{digest:x}") == DIGEST && before == files()?,
        "Samba ABI changed",
    )?;
    Ok(before)
}

pub fn available() -> bool {
    static VERIFIED: OnceLock<Option<Files>> = OnceLock::new();
    VERIFIED
        .get_or_init(|| {
            verify()
                .inspect_err(|e| {
                    tracing::error!(%e, "Smart Pool folders stay read-only: the installed Samba packages were not accepted");
                })
                .ok()
        })
        .as_ref()
        .is_some_and(|expected| files().is_ok_and(|actual| &actual == expected))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn package_and_broker_pins_agree() {
        let recipe = include_str!("../../../../../../packaging/samba/PKGBUILD");
        for line in PIN.lines().take(2) {
            assert!(recipe.contains(&format!("'{}'", line.replace(' ', "="))));
        }
        let (_, version) = PIN.lines().last().unwrap().split_once(' ').unwrap();
        let (pkgver, pkgrel) = version.split_once('-').unwrap();
        assert!(recipe.contains(&format!("pkgver={pkgver}\n")));
        assert!(recipe.contains(&format!("pkgrel={pkgrel}\n")));
        let system = include_str!("../../../../../../packaging/arch/PKGBUILD");
        assert!(system.contains(&format!("enzimos-smart-vfs={version} ")));
        assert!(recipe.contains(DIGEST));
        let source = include_str!("../../../../../../packaging/samba/enzim_smart.c");
        assert!(source.contains("SMB_VFS_INTERFACE_VERSION != 53"));
        assert!(source.contains("smb_register_vfs("));
    }
}
