//! Classify the complete inventory before any finish write. A remembered
//! generation does not establish that an unfenced missing writer was idle.
use super::media::{RecordDisk, Slot};
use super::records::{Layout, Member, Revision, decode};
use super::store::History;
use super::{Result, invalid, require};
use std::collections::BTreeSet;

#[derive(Debug, PartialEq, Eq)]
pub enum MemberState {
    Current,
    Prepared,
    Stale,
    Corrupt,
    Retired,
    Foreign,
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Assembly {
    /// A locally decided and fully finished layout. The provider must
    /// still verify actual chunk profiles and any outstanding job fences.
    /// The layout records historical grants. Before publishing, verify
    /// each one against the enabled account with Store::permits.
    Ready {
        revision: Revision,
        layout: Box<Layout>,
    },
    NeedsDecision(Vec<(String, MemberState)>),
    Fenced(String),
    Uncommitted,
    Destroyed,
}

pub(super) fn unique(devices: &[RecordDisk]) -> Result<()> {
    let mut ids = BTreeSet::new();
    let mut partitions = BTreeSet::new();
    let mut pvs = BTreeSet::new();
    let mut paths = BTreeSet::new();
    for device in devices {
        let m = &device.member;
        m.validate()?;
        require(
            ids.insert(&m.disk.id)
                && paths.insert(&m.disk.by_id)
                && partitions.insert(&m.records_guid)
                && partitions.insert(&m.data_guid)
                && pvs.insert(&m.pv_uuid),
            "duplicate device, partition or PV",
        )?;
    }
    Ok(())
}

pub(super) struct Inspect {
    pub state: MemberState,
    pub current: Option<usize>,
}

pub(super) fn inspect(history: &History, disk: &RecordDisk) -> Result<Inspect> {
    let mut result = Inspect {
        state: MemberState::Stale,
        current: None,
    };
    let mut damaged = false;
    for index in 0..2 {
        let header = match disk.slot(index)? {
            Slot::Empty => continue,
            Slot::Valid(h) => h,
            Slot::Corrupt(header) => {
                damaged = true;
                // Even if its payload is unreadable, a verified header
                // still witnesses a potentially divergent decision.
                let Some(h) = header else { continue };
                require(
                    history.decided(&h.revision) || (!h.decided && history.aborted(&h.revision)),
                    "corrupt copy with conflicting history",
                )?;
                continue;
            }
        };
        let revision = &header.revision;
        if header.decided
            && history
                .origin
                .as_ref()
                .is_some_and(|d| d.revision == *revision && d.required.contains(&disk.member))
        {
            continue;
        }
        if revision.installation != history.installation || revision.pool != history.pool {
            return Ok(Inspect {
                state: MemberState::Foreign,
                current: None,
            });
        }
        if header.decided && !history.decided(revision) {
            return Err(invalid("disk has a newer or conflicting history"));
        }
        if Some(revision) == history.tip() {
            require(
                result.current.replace(index).is_none(),
                "duplicate current slots",
            )?;
            result.state = if header.decided {
                MemberState::Current
            } else {
                MemberState::Prepared
            };
        } else if !header.decided && !history.aborted(revision) && !history.decided(revision) {
            return Err(invalid("unrecognized prepared transaction"));
        }
    }
    if damaged {
        result.state = MemberState::Corrupt;
    }
    Ok(result)
}

pub(super) fn assemble(history: &History, devices: &[RecordDisk]) -> Result<Assembly> {
    if history.destroyed {
        return Ok(Assembly::Destroyed);
    }
    unique(devices)?;
    let Some(head) = &history.head else {
        return Ok(Assembly::Uncommitted);
    };
    let mut states = Vec::new();
    let mut finish = Vec::new();
    let mut layout = None;
    for member in &head.required {
        let Some(disk) = devices.iter().find(|d| &d.member == member) else {
            states.push((member.records_guid.clone(), MemberState::Missing));
            continue;
        };
        let observed = inspect(history, disk)?;
        if observed.state != MemberState::Corrupt
            && let Some(i) = observed.current
        {
            if layout.is_none() {
                let Slot::Valid(h) = disk.slot(i)? else {
                    return Err(invalid("current slot changed"));
                };
                require(h.revision == head.revision, "head changed")?;
                let bytes = disk.body(i, &h)?;
                require(
                    super::records::digest(&bytes) == head.revision.digest,
                    "body changed",
                )?;
                let body: Layout = decode(&bytes)?;
                require(
                    body.members == head.required && body.retired == head.retired,
                    "decision membership differs",
                )?;
                layout = Some(body);
            }
            if observed.state == MemberState::Prepared {
                finish.push((disk, i));
            }
        }
        states.push((member.records_guid.clone(), observed.state));
    }
    for disk in devices {
        if head.required.contains(&disk.member) {
            continue;
        }
        let state = if head.retired.contains(&disk.member) {
            match inspect(history, disk)?.state {
                MemberState::Stale => MemberState::Retired,
                MemberState::Foreign => MemberState::Foreign,
                _ => MemberState::Corrupt,
            }
        } else {
            MemberState::Foreign
        };
        states.push((disk.member.records_guid.clone(), state));
    }
    if states.iter().any(|(_, s)| {
        !matches!(
            s,
            MemberState::Current | MemberState::Prepared | MemberState::Retired
        )
    }) {
        return Ok(Assembly::NeedsDecision(states));
    }
    for (disk, index) in finish {
        disk.finish(index, &head.revision)?;
    }
    Ok(Assembly::Ready {
        revision: head.revision.clone(),
        layout: Box::new(layout.ok_or_else(|| invalid("no authoritative body"))?),
    })
}

/// A replacement must retain the original binding or use entirely new
/// partition identities. A retired record can never silently rejoin.
pub(super) fn transition(previous: &[Member], retired: &[Member], next: &Layout) -> Result<()> {
    for old in previous {
        require(
            next.members.contains(old) || next.retired.contains(old),
            "removed member lacks tombstone",
        )?;
    }
    for old in retired {
        require(next.retired.contains(old), "lost tombstone")?;
    }
    for member in &next.retired {
        require(
            previous.contains(member) || retired.contains(member),
            "unknown tombstone",
        )?;
    }
    Ok(())
}
