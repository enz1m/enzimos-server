//! The first pass that makes both sides of a new Fast mirror equal. Until it
//! ends, the HDD side has blocks that were never written. They have no
//! checksum and can't be read. No file is in them.
use super::ssd_tier::{self, FastMirrorRecord};
use super::{IntentMount, RecordDisk, Result, Store, linux, records, require, unavailable};
use enzimos_server_protocol::SmartOperation;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Duration;

/// Older servers would treat such a mirror as complete.
const MIN_READER: u32 = 5;

/// Recorded with the pool from the creation of a mirror to the end of its
/// first pass.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FirstPass {
    min_reader: u32,
}

impl FirstPass {
    pub(super) fn new() -> Self {
        Self {
            min_reader: MIN_READER,
        }
    }
    pub(super) fn valid(&self) -> bool {
        self.min_reader == MIN_READER
    }
}

/// Everything looks at the start and the end of a new disk, mdadm included, so
/// they have to be readable.
pub(super) fn erase_ends(map: &str) -> Result<()> {
    erase_edges(map, 0)
}

/// md can put its data anywhere that fits. Even at either extreme the
/// unwritten part must lie entirely inside the copy.
fn edges(size: u64, surplus_sectors: u64) -> [(u64, u64); 2] {
    let extra = surplus_sectors.div_ceil(2048);
    let start = extra.max(256);
    let end = extra.saturating_add(1).max(8);
    let mib = size.div_ceil(1 << 20);
    [(0, start.min(mib)), (mib.saturating_sub(end), end.min(mib))]
}

#[test]
fn the_copy_and_the_erased_ends_cover_the_whole_side() {
    let copy = 4_169_984;
    for size in [4_174_128, 4_247_728, 5_000_008] {
        let [(0, start), (tail, end)] = edges(size * 512, size - copy) else {
            unreachable!()
        };
        assert!(start * 2048 >= size - copy);
        assert!(tail * 2048 <= copy);
        assert!((tail + end) * 2048 >= size);
    }
}

pub(super) fn erase_edges(map: &str, surplus_sectors: u64) -> Result<()> {
    let size: u64 = linux::command("blockdev", &["--getsize64", map])?
        .trim()
        .parse()
        .map_err(unavailable)?;
    let to = format!("of={map}");
    for (seek, count) in edges(size, surplus_sectors) {
        let left = size - (seek << 20);
        linux::command(
            "dd",
            &[
                "if=/dev/zero",
                &to,
                "bs=1M",
                "iflag=count_bytes",
                "oflag=seek_bytes",
                "conv=notrunc,fsync",
                "status=none",
                &format!("seek={}", seek << 20),
                &format!("count={}", left.min(count << 20)),
            ],
        )?;
    }
    Ok(())
}

/// Forgets the first pass of every mirror whose pass md finished.
pub(super) fn finish(mount: &IntentMount) {
    for (pool, fm) in ssd_tier::live_mirrors() {
        if fm.first_pass.is_none() || !pass_ended(&pool, &fm.home_id) {
            continue;
        }
        if let Err(e) = forget(mount, &pool, &fm) {
            tracing::warn!(pool, home = %fm.home_id, %e, "end of the first pass of a Fast mirror not recorded");
        }
    }
}

fn pass_ended(pool: &str, home: &str) -> bool {
    let md = super::telemetry::md_dir(&ssd_tier::fast_mirror_md_path(pool, home));
    md.is_some_and(|md| complete(&md))
}

/// Whether the first pass still runs, so there is nothing to compare yet.
pub(super) fn running(pool: &str, fm: &FastMirrorRecord) -> bool {
    let md = super::telemetry::md_dir(&ssd_tier::fast_mirror_md_path(pool, &fm.home_id));
    fm.first_pass.is_some() && md.is_some_and(|md| unfinished(&md))
}

fn unfinished(md: &Path) -> bool {
    reads(md, "degraded", "0")
        && (!reads(md, "resync_start", "none") || reads(md, "sync_action", "resync"))
}

fn reads(md: &Path, file: &str, wanted: &str) -> bool {
    std::fs::read_to_string(md.join(file)).is_ok_and(|v| v.trim() == wanted)
}

pub(super) fn no_gaps(md: &Path, side: &str) -> bool {
    reads(md, &format!("{side}/bad_blocks"), "")
        && reads(md, &format!("{side}/unacknowledged_bad_blocks"), "")
}

/// Whether md wrote every block of both sides. It goes on after an error and
/// only notes the area as bad.
fn complete(md: &Path) -> bool {
    let reads = |file: &str, wanted: &str| reads(md, file, wanted);
    let sides = ["rd0", "rd1"];
    reads("degraded", "0")
        && reads("sync_action", "idle")
        && reads("resync_start", "none")
        && sides.iter().all(|side| {
            std::fs::read_to_string(md.join(side).join("state"))
                .is_ok_and(|s| s.trim().split(',').any(|s| s == "in_sync"))
                && no_gaps(md, side)
        })
}

fn forget(mount: &IntentMount, pool: &str, fm: &FastMirrorRecord) -> Result<()> {
    let _lease = super::acquire_pool_lease(pool, "smart-fast-mirror-first-pass")?;
    let md = ssd_tier::fast_mirror_md_path(pool, &fm.home_id);
    // Both disks have to hold the pass before the note about it goes.
    std::fs::File::open(&md)
        .and_then(|md| md.sync_all())
        .map_err(unavailable)?;
    for side in ["ssd", "hdd"] {
        let name = ssd_tier::fast_mirror_integrity_name(pool, &fm.home_id, side);
        ssd_tier::verify_dm_integrity_zero_mismatches(&name)?;
    }
    require(pass_ended(pool, &fm.home_id), "the Fast mirror lost a side")?;
    let mut s = Store::open_wait(mount.clone(), Duration::from_secs(5))?;
    s.check_pool_admitted(pool)?;
    let base = s.history(pool)?.tip().cloned();
    let base = base.ok_or_else(|| unavailable("missing pool head"))?;
    let mut next = s.verified_layout(pool)?.as_ref().clone();
    let Some(own) = (next.fast_mirrors.iter_mut())
        .find(|f| f.home_id == fm.home_id && f.md_uuid == fm.md_uuid && f.first_pass.is_some())
    else {
        return Ok(());
    };
    own.first_pass = None;
    let own = own.clone();
    let disks = next.members.iter().cloned().map(RecordDisk::open);
    let disks = disks.collect::<Result<Vec<_>>>()?;
    let digest = records::digest(format!("first-pass:{pool}:{}", fm.home_id).as_bytes());
    s.commit(
        pool,
        Some(&base),
        SmartOperation::SmartPoolGrow,
        &digest,
        &next,
        &disks,
    )?;
    drop(disks);
    s.advance_live(&base)?;
    tracing::info!(pool, home = %fm.home_id, "both sides of the Fast mirror are complete");
    ssd_tier::follow_fast_mirror(pool, &own, &s.journal, true)
}

#[test]
fn a_pass_with_a_skipped_area_is_not_complete() {
    let md = tempfile::tempdir().unwrap();
    let put = |file: &str, text: &str| std::fs::write(md.path().join(file), text).unwrap();
    for side in ["rd0", "rd1"] {
        std::fs::create_dir(md.path().join(side)).unwrap();
        put(&format!("{side}/state"), "in_sync,write_mostly\n");
        put(&format!("{side}/bad_blocks"), "");
        put(&format!("{side}/unacknowledged_bad_blocks"), "");
    }
    put("degraded", "0\n");
    put("sync_action", "idle\n");
    put("resync_start", "none\n");
    assert!(complete(md.path()));
    put("rd1/bad_blocks", "4096 128\n");
    assert!(!complete(md.path()) && !unfinished(md.path()));
    put("rd1/bad_blocks", "");
    put("resync_start", "8192\n");
    assert!(!complete(md.path()) && unfinished(md.path()));
}
