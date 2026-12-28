//! Saving on one side of a Fast mirror whose other side is lost. Only a person
//! turns this on. Every disk of the pool records it before the first save, so
//! that a disk that comes back later can't pass for the current one.
use super::ssd_tier::{self, FastMirrorRecord};
use super::{
    Layout, RecordDisk, Result, Revision, Store, activation, invalid, journal::Journal, readiness,
    require, writers,
};
use enzimos_server_protocol::SmartOperation;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;

/// Older servers must not open a pool that carries this.
const MIN_READER: u32 = 5;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct OneSide {
    min_reader: u32,
    /// `"ssd"` or `"hdd"`
    pub side: String,
}

impl OneSide {
    pub(super) fn valid(&self) -> bool {
        self.min_reader == MIN_READER && matches!(self.side.as_str(), "ssd" | "hdd")
    }
}

impl FastMirrorRecord {
    pub(super) fn side(&self, side: &str) -> &BTreeSet<String> {
        if side == "ssd" {
            &self.ssd_side
        } else {
            &self.hdd_side
        }
    }
}

impl Layout {
    pub(super) fn saves_on_one_side(&self, fm: &FastMirrorRecord) -> bool {
        !self.local.rebuilding.contains(&fm.home_id)
            && fm
                .saves_on
                .as_ref()
                .is_some_and(|on| fm.side(&on.side).iter().all(|m| !self.lost(m)))
    }

    /// The side that is left once the pool goes on without the other one.
    pub(super) fn side_left(&self, fm: &FastMirrorRecord) -> Option<&'static str> {
        let gone = |side: &str| fm.side(side).iter().any(|m| self.lost(m));
        match (gone("ssd"), gone("hdd")) {
            (false, true) => Some("ssd"),
            (true, false) => Some("hdd"),
            _ => None,
        }
    }
}

fn unchecked_path(pool: &str, home_id: &str) -> String {
    format!("pools/{pool}/fast-mirror-unchecked-{home_id}")
}

/// The new side went in after saves without a second copy. The warning stays
/// until a full check finds both copies equal.
pub(super) fn note_unchecked(j: &Journal, pool: &str, fm: &FastMirrorRecord) -> Result<()> {
    if fm.saves_on.is_none() {
        return Ok(());
    }
    j.replace(&unchecked_path(pool, &fm.home_id), &Some(&fm.md_uuid))
}

pub(super) fn unchecked(j: &Journal, pool: &str, fm: &FastMirrorRecord) -> Result<bool> {
    let path = unchecked_path(pool, &fm.home_id);
    Ok(fm.saves_on.is_none()
        && j.exists(&path)?
        && j.single::<Option<String>>(&path)?.as_ref() == Some(&fm.md_uuid))
}

pub(super) fn checked(j: &Journal, pool: &str, fm: &FastMirrorRecord) -> Result<()> {
    if unchecked(j, pool, fm)? {
        j.replace(&unchecked_path(pool, &fm.home_id), &None::<String>)?;
    }
    Ok(())
}

/// The side to save on, or None to stop that.
pub(super) fn side_to_save_on(
    layout: &Layout,
    fm: &FastMirrorRecord,
    params: &Value,
) -> Result<Option<&'static str>> {
    if params["on"] == false {
        return Ok(None);
    }
    layout
        .side_left(fm)
        .filter(|_| params["on"] == true && layout.local.missing.is_empty())
        .map(Some)
        .ok_or_else(|| {
            invalid("This is only possible when the pool goes on without one side of the Fast mirror and all its other disks are connected")
        })
}

pub(super) fn review(
    s: &Store,
    pool: &str,
    layout: &Layout,
    fm: &FastMirrorRecord,
    params: &Value,
) -> Result<()> {
    require(
        !super::pool_busy(pool) && !s.has_active_job(pool)?,
        "A Fast mirror is being rebuilt or the pool is busy. Try again when that is done.",
    )?;
    let Some(side) = side_to_save_on(layout, fm, params)? else {
        require(
            fm.saves_on.is_some(),
            "This folder doesn't save on one side",
        )?;
        return readiness::require_closed(pool, layout, Some(&fm.fs_uuid));
    };
    require(params["confirm"] == layout.name, "type the pool name")?;
    require(fm.saves_on.is_none(), "This folder already saves")?;
    require(
        !layout.home_held(&fm.fs_uuid),
        "This folder waits for a check of its disks. Check the pool first.",
    )?;
    // Opening the older copy already recorded the owner's choice. A returned
    // disk stays reserved for Copy newer files, outside the active mirror.
    if let Some(copy) = ssd_tier::newer_copy(pool, &fm.home_id, &layout.members, &s.journal)? {
        require(
            copy.disks.iter().all(|disk| {
                layout
                    .retired
                    .iter()
                    .any(|m| m.records_guid == disk.records_guid)
                    && !fm.side(side).contains(&disk.records_guid)
            }),
            "The disk holding newer files is not separate from this pool",
        )?;
    }
    require(
        ssd_tier::newest_side(pool, fm, &s.journal)?.as_deref() == Some(side)
            && super::linux::mounted(
                &ssd_tier::fast_mirror_mount_path(pool, &fm.home_id),
                &fm.fs_uuid,
                5,
            )?,
        "The files that are left may not be the newest ones, so nothing can be saved here",
    )
}

impl Store {
    /// Records on every disk where a Fast mirror saves, then opens it that way.
    /// A power cut before the record changes nothing. After it, the next start
    /// opens the home as recorded.
    pub(super) fn set_one_side(
        &mut self,
        pool: &str,
        home_id: &str,
        side: Option<&str>,
        digest: &str,
    ) -> Result<Revision> {
        let (mut base, mut layout) = self.ready(pool)?;
        let fm = find(&layout, home_id)?.clone();
        if side.is_none() {
            if let Some(c) = writers::cohort::Cohort::lookup_home(pool, &fm.fs_uuid) {
                require(c.close_admission()?, "files are still being saved")?;
                readiness::stop_area_folders(pool, &fm.fs_uuid)?;
                readiness::detach_area_folders(&layout, &fm.fs_uuid)?;
                c.retire(self)?;
                (base, layout) = self.ready(pool)?;
            }
            super::absence::release(pool, &layout, &fm.fs_uuid)?;
        } else {
            // This server's own note comes first, so that no save is possible
            // that it doesn't know the place of.
            let noted = ssd_tier::record_live_fast_mirror_authority(pool, &fm, &self.journal)?;
            require(
                noted.is_some_and(|a| Some(a.authoritative_side.as_str()) == side),
                "the side that is left changed",
            )?;
        }
        super::failpoint("one-side-before-commit")?;
        let mut next = layout.clone();
        for f in next
            .fast_mirrors
            .iter_mut()
            .filter(|f| f.home_id == home_id)
        {
            f.saves_on = side.map(|side| OneSide {
                min_reader: MIN_READER,
                side: side.to_owned(),
            });
        }
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let decided = self.commit(
            pool,
            Some(&base),
            SmartOperation::SmartPoolJobControl,
            digest,
            &next,
            &disks,
        )?;
        drop(disks);
        super::failpoint("one-side-after-commit")?;
        self.advance_live(&base)?;
        if side.is_some() {
            super::absence::release(pool, &next, &fm.fs_uuid)?;
        }
        self.activate(pool, false)?;
        let dir = ssd_tier::fast_mirror_mount_path(pool, home_id);
        require(
            super::linux::mounted(&dir, &fm.fs_uuid, 5)?
                && activation::option(&dir, if side.is_some() { "rw" } else { "ro" })?,
            "The change is recorded, but the folder isn't open yet",
        )?;
        Ok(decided)
    }

    /// Ends a replacement that brought no new side. A start during the rebuild
    /// left the folder read-only, so one that saves on one side opens again.
    pub(super) fn end_fast_mirror_replacement(&self, pool: &str, home_id: &str) -> Result<()> {
        self.journal.replace(
            &format!("pools/{pool}/fast-mirror-replace-job"),
            &None::<ssd_tier::FastMirrorReplaceJob>,
        )?;
        let layout = self.verified_layout(pool)?;
        let Ok(fm) = find(&layout, home_id) else {
            return Ok(());
        };
        if layout.saves_on_one_side(fm)
            && !layout.home_held(&fm.fs_uuid)
            && let Err(e) =
                ssd_tier::open_fast_mirror(pool, fm, &layout, &layout.members, &self.journal)
        {
            tracing::warn!(pool, home = home_id, %e, "a Fast mirror stays read-only");
        }
        Ok(())
    }
}

fn find<'a>(layout: &'a Layout, home_id: &str) -> Result<&'a FastMirrorRecord> {
    layout
        .fast_mirrors
        .iter()
        .find(|f| f.home_id == home_id)
        .ok_or_else(|| invalid("unknown FastMirror home"))
}

#[cfg(test)]
mod tests {
    use super::super::records::{self, encode};
    use super::*;

    #[test]
    fn a_mirror_saves_on_one_side_only_by_choice_and_not_during_its_rebuild() {
        let members: Vec<_> = (1..=2).map(super::super::tests::member).collect();
        let [ssd, hdd] = [0, 1].map(|i| members[i].records_guid.clone());
        let (id, home) = ("1".repeat(32), "fs".to_owned());
        let mut l = Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: "pool".into(),
            members: members.clone(),
            retired: vec![],
            areas: vec![],
            parity_sets: vec![],
            fast_mirrors: vec![FastMirrorRecord {
                home_id: id.clone(),
                ssd_side: [ssd].into(),
                hdd_side: [hdd].into(),
                md_uuid: "md".into(),
                fs_uuid: home.clone(),
                exported_sectors: 1000,
                degraded_writer_epoch: false,
                saves_on: None,
                first_pass: None,
                marks: None,
            }],
            cache_attachments: vec![],
            folders: vec![],
        };
        let plain = encode(&l.fast_mirrors[0]).unwrap();
        assert!(!String::from_utf8(plain).unwrap().contains("saves"));

        let stopped = |disk: &str| {
            let disks = BTreeSet::from([disk.to_owned()]);
            super::super::failing::stopped_disks(&l, &[(id.clone(), disks)].into())
        };
        let ssd = &members[0].records_guid;
        assert_eq!(stopped(ssd), BTreeSet::from([ssd.clone()]));
        assert!(stopped("an earlier disk").is_empty());

        l.retired.push(members[0].clone());
        assert_eq!(l.side_left(&l.fast_mirrors[0]), Some("hdd"));
        assert!(l.home_closed(&home) && l.home_waits(&home));

        l.fast_mirrors[0].saves_on = Some(OneSide {
            min_reader: MIN_READER,
            side: "hdd".into(),
        });
        assert!(!l.home_closed(&home) && l.home_exposed(&home));
        assert!(records::is_newer(&encode(&l.fast_mirrors[0]).unwrap()));

        l.local.rebuilding.insert(id);
        assert!(l.home_closed(&home));
        l.local.rebuilding.clear();
        l.retired.push(members[1].clone());
        assert!(l.home_closed(&home));
    }
}
