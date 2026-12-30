//! Kernel observations for periodic work only. An unknown or busy disk
//! never counts as quiet. These observations cannot admit a writer.
use super::{Member, parity, records::ParitySet};
use std::path::Path;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Disk {
    sequence: u64,
    sectors: u64,
    reads: u64,
    other: u64,
}

fn sample(dir: &Path) -> Option<Disk> {
    let field = |key| std::fs::read_to_string(dir.join(key)).ok();
    if field("queue/iostats")?.trim() != "1" {
        return None;
    }
    let stat = field("stat")?;
    let (completed, waiting) = super::super::silent::counters(&stat)?;
    let reads = stat.split_whitespace().next()?.parse().ok()?;
    if waiting != 0 {
        return None;
    }
    Some(Disk {
        sequence: field("diskseq")?.trim().parse().ok()?,
        sectors: field("size")?.trim().parse().ok()?,
        reads,
        other: completed.checked_sub(reads)?,
    })
}

pub(super) fn disks(members: &[Member]) -> Option<Vec<Disk>> {
    if members.is_empty() {
        return None;
    }
    members
        .iter()
        .map(|m| {
            if !super::absence::attached(m) {
                return None;
            }
            let dev = std::fs::canonicalize(&m.disk.by_id).ok()?;
            let dir = Path::new("/sys/block").join(dev.file_name()?);
            if std::fs::read_to_string(dir.join("device/state"))
                .ok()?
                .trim()
                != "running"
            {
                return None;
            }
            sample(&dir)
        })
        .collect()
}

// A full status check reads records and LVM labels. A concurrent reader
// can be counted with it, but only reads may change on any member.
pub(super) struct Probe {
    before: Vec<Disk>,
    pub after: Vec<Disk>,
}

impl Probe {
    pub fn checked(before: Vec<Disk>, after: Vec<Disk>) -> Option<Self> {
        (before.len() == after.len()
            && !before.is_empty()
            && before.iter().zip(&after).all(|(old, new)| {
                old.sequence == new.sequence
                    && old.sectors == new.sectors
                    && old.other == new.other
                    && old.reads <= new.reads
            }))
        .then_some(Self { before, after })
    }

    pub fn account(&self, saved: &mut Option<Vec<Disk>>) {
        if saved.as_ref() == Some(&self.before) {
            *saved = Some(self.after.clone());
        }
    }
}

// The header check reads each present member once, below md. Account for
// only that request. An extra request or a retry forces another check.
pub(super) fn arrays(pool: &str, set: &ParitySet, reading: bool) -> Option<Vec<Disk>> {
    let mut disks = Vec::new();
    for (tier, members) in set.groups() {
        let path = parity::span::tier_md_path(pool, &set.home_id, tier);
        let md = parity::md_dir(&path).ok()?;
        if parity::md_field(&md, "array_state").ok()? != "clean" {
            return None;
        }
        disks.push(sample(md.parent()?)?);
        for (i, m) in members.iter().enumerate() {
            if !m.absent.0 {
                let mut disk = sample(&md.join(format!("rd{i}/block")))?;
                disk.reads = disk.reads.checked_add(u64::from(reading))?;
                disks.push(disk);
            }
        }
    }
    Some(disks)
}

#[test]
fn only_the_reads_of_a_current_probe_can_be_counted() {
    let disk = Disk {
        sequence: 1,
        sectors: 256,
        reads: 8,
        other: 2,
    };
    let before = vec![
        disk.clone(),
        Disk {
            sequence: 2,
            ..disk
        },
    ];
    let mut after = before.clone();
    after[0].reads += 4;
    after[1].reads += 3;
    let probe = Probe::checked(before.clone(), after.clone()).unwrap();
    let mut saved = Some(before.clone());
    probe.account(&mut saved);
    assert_eq!(saved.as_ref(), Some(&after));

    let mut pending = before.clone();
    pending[1].reads -= 1;
    let mut saved = Some(pending.clone());
    probe.account(&mut saved);
    assert_eq!(saved, Some(pending));
    after[1].other += 1;
    assert!(Probe::checked(before, after).is_none());
}
