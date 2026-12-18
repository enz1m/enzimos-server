//! Walk by pinned descriptors, without following a share's symlinks,
//! opening device nodes, crossing mounts or entering child subvolumes.
use super::{Layout, Result, Revision, Store, require, unavailable};
use rustix::fs::{self, Dir, FileType, IFlags, Mode, OFlags, ResolveFlags};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::os::unix::fs::MetadataExt;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Counts {
    unchecked_files: u64,
    inherited_directories: u64,
    owners: BTreeMap<u32, u64>,
}
#[derive(Serialize, Deserialize)]
pub(super) struct Scan {
    revision: Revision,
    at: i64,
    folders: BTreeMap<String, Counts>,
}
fn walk(
    file: &File,
    depth: u32,
    seen: &mut BTreeSet<u64>,
    visit: &mut impl FnMut(&File, &std::fs::Metadata) -> Result<()>,
) -> Result<()> {
    let m = file.metadata().map_err(unavailable)?;
    require(
        depth <= 128 && (depth == 0 || m.ino() != 256),
        "unexpected nested subvolume or depth",
    )?;
    require(m.is_file() || m.is_dir(), "unexpected file type")?;
    if m.is_file() && m.nlink() > 1 {
        require(seen.len() < 100_000, "too many hard-link groups")?;
        if !seen.insert(m.ino()) {
            return Ok(());
        }
    }
    visit(file, &m)?;
    if m.is_dir() {
        for e in Dir::read_from(file).map_err(unavailable)? {
            let e = e.map_err(unavailable)?;
            let n = e.file_name();
            if matches!(n.to_bytes(), b"." | b"..") || e.file_type() == FileType::Symlink {
                continue;
            }
            require(
                matches!(e.file_type(), FileType::RegularFile | FileType::Directory),
                "special file in folder",
            )?;
            let fd = fs::openat2(
                file,
                n,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
            )
            .map_err(unavailable)?;
            walk(&File::from(fd), depth + 1, seen, visit)?;
        }
    }
    Ok(())
}
fn root(pool: &str, f: &super::Folder) -> Result<File> {
    let path = super::activation::path(pool, &f.area);
    require(
        super::linux::mounted(&path, &f.area, 5)?,
        "area unavailable for scan",
    )?;
    let dir = format!("{path}/f{}", f.id);
    require(
        super::folders::identity(&dir)? == Some((f.subvolume_id, f.subvolume_uuid.clone())),
        "folder changed",
    )?;
    Ok(File::from(
        fs::open(
            &dir,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(unavailable)?,
    ))
}
fn inspect(file: &File) -> Result<Counts> {
    let mut counts = Counts::default();
    walk(file, 0, &mut BTreeSet::new(), &mut |fd, m| {
        require(counts.owners.len() < 4096, "owner inventory too large")?;
        *counts.owners.entry(m.uid()).or_default() += 1;
        if fs::ioctl_getflags(fd)
            .map_err(unavailable)?
            .contains(IFlags::NOCOW)
        {
            if m.is_dir() {
                counts.inherited_directories += 1
            } else {
                counts.unchecked_files += 1
            }
        }
        Ok(())
    })?;
    Ok(counts)
}
impl Store {
    pub(super) fn recent_scan(&self, revision: &Revision, now: i64) -> Option<Scan> {
        let scan: Scan = self
            .journal
            .single(&format!("pools/{}/audit", revision.pool))
            .ok()?;
        (scan.revision == *revision && (0..86400).contains(&now.saturating_sub(scan.at)))
            .then_some(scan)
    }
    pub(super) fn scan(&self, revision: &Revision, layout: &Layout, now: i64) -> Result<Scan> {
        let mut folders = BTreeMap::new();
        for f in layout.folders.iter().filter(|f| f.retained_until.is_none()) {
            folders.insert(f.id.clone(), inspect(&root(&revision.pool, f)?)?);
        }
        let scan = Scan {
            revision: revision.clone(),
            at: now,
            folders,
        };
        self.journal
            .replace(&format!("pools/{}/audit", revision.pool), &scan)?;
        Ok(scan)
    }
}
#[test]
fn metadata_walk_skips_symlinks_and_visits_hard_links_once() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    std::fs::write(p.join("a"), b"data").unwrap();
    std::fs::hard_link(p.join("a"), p.join("b")).unwrap();
    std::os::unix::fs::symlink("/", p.join("outside")).unwrap();
    let mut n = 0;
    walk(
        &File::open(p).unwrap(),
        0,
        &mut BTreeSet::new(),
        &mut |_, _| {
            n += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(n, 2);
}
