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
            Slot::Valid(h) | Slot::Corrupt(Some(h))
                if history.inherited(&disk.member, &h.revision) =>
            {
                continue;
            }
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

fn prepared_copy(
    devices: &[RecordDisk],
    target: &super::store::Decision,
) -> Result<Option<Vec<u8>>> {
    for peer in devices
        .iter()
        .filter(|d| target.required.contains(&d.member))
    {
        for i in 0..2 {
            if let Slot::Valid(h) = peer.slot(i)?
                && !h.decided
                && h.revision == target.revision
            {
                let body = peer.body(i, &h)?;
                require(
                    super::records::digest(&body) == target.revision.digest,
                    "peer changed",
                )?;
                let layout: Layout = decode(&body)?;
                require(
                    layout.members == target.required && layout.retired == target.retired,
                    "peer membership differs",
                )?;
                return Ok(Some(body));
            }
        }
    }
    Ok(None)
}

// A retained member always writes opposite its verified parent. An abort
// can already be durable by the time the inventory is opened for replay.
fn repair_interrupted(
    history: &History,
    devices: &[RecordDisk],
    states: &[(String, MemberState)],
) -> Result<bool> {
    let (parent, target) = if history.unfinished {
        (history.previous.as_ref(), history.head.as_ref())
    } else {
        (history.head.as_ref(), history.last_abort.as_ref())
    };
    let (Some(parent), Some(target)) = (parent, target) else {
        return Ok(false);
    };
    let mut repairs = Vec::new();
    let mut partial = None;
    let mut resets = Vec::new();
    let can_reset = history.settled() && !states.iter().any(|(_, s)| *s == MemberState::Prepared);
    for (guid, state) in states {
        match state {
            MemberState::Current | MemberState::Prepared | MemberState::Retired => continue,
            MemberState::Corrupt => (),
            _ => return Ok(false),
        }
        let Some(disk) = devices.iter().find(|d| d.member.records_guid == *guid) else {
            return Ok(false);
        };
        if !parent.required.contains(&disk.member) || !target.required.contains(&disk.member) {
            return Ok(false);
        }
        let is_parent = |slot: &Slot| matches!(slot, Slot::Valid(h) if h.decided && h.revision == parent.revision);
        let index = match (disk.slot(0)?, disk.slot(1)?) {
            (a, Slot::Corrupt(_)) if is_parent(&a) => 1,
            (Slot::Corrupt(_), b) if is_parent(&b) => 0,
            _ => return Ok(false),
        };
        // A second interruption can leave sectors of the header two generations back.
        let mut previous = None;
        if !history.unfinished && parent.revision.generation > 1 {
            for peer in devices
                .iter()
                .filter(|d| d.member != disk.member && parent.required.contains(&d.member))
            {
                for i in 0..2 {
                    if let Slot::Valid(mut h) = peer.slot(i)?
                        && h.decided
                        && history.decided(&h.revision)
                        && parent.revision.generation - 1 == h.revision.generation
                        && parent.revision.parent.as_ref() == Some(&h.revision.digest)
                    {
                        h.disk = disk.member.clone();
                        previous = Some(*h);
                    }
                }
            }
        }
        let header = match disk.interrupted_header(index, target, history.unfinished, previous) {
            Err(e) if can_reset && e.0 == "smart-record-invalid" => None,
            result => result?,
        };
        if let Some(h) = header {
            repairs.push((disk, index, h));
        } else if !history.unfinished
            && partial.is_none()
            && let Some(body) = prepared_copy(devices, target)?
            && disk.partial_prepare(index, &body)?
        {
            partial = Some((disk, index, body));
        } else if can_reset {
            // After an abort, only the decided parent is needed. Inspect
            // rejected conflicting headers. Check all members before erasing.
            resets.push((disk, index));
        } else {
            return Ok(false);
        }
    }
    for (disk, index) in &resets {
        disk.clear_slot(*index)?;
    }
    if let Some((disk, index, body)) = &partial {
        disk.prepare(*index, &target.revision, body)?;
    }
    for (disk, index, h) in &repairs {
        disk.header(*index, h)?;
    }
    Ok(!resets.is_empty() || partial.is_some() || !repairs.is_empty())
}

pub(super) fn assemble(history: &History, devices: &[RecordDisk]) -> Result<Assembly> {
    let result = classify(history, devices)?;
    if let Assembly::NeedsDecision(states) = &result
        && repair_interrupted(history, devices, states)?
    {
        return classify(history, devices);
    }
    Ok(result)
}

fn classify(history: &History, devices: &[RecordDisk]) -> Result<Assembly> {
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
