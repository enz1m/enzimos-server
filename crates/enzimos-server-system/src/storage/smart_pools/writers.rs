//! Exclusive per-pool writer admission. No client chooses a device or job.
use super::{Area, Layout, Result, Revision, Store, activation, growth, invalid, require};
use enzimos_server_protocol::{SmartOperation, SmartPreset};
use std::collections::BTreeMap;

pub fn eligible(layout: &Layout, area: &Area) -> bool {
    area.preset == SmartPreset::Safe
        && area.legs.len() == 2
        && area.devices.len() == 2
        && area.devices.values().map(|d| d.bytes).min()
            == area.devices.values().map(|d| d.bytes).max()
        && area.legs.iter().all(|id| {
            area.devices.contains_key(id) && layout.members.iter().any(|m| m.records_guid == *id)
        })
        && !activation::degraded(layout)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Capacity {
    Ready,
    Grow(u64),
    Full,
}

/// Inputs are *per leg*, in bytes, after metadata and other commitments.
/// A speculative early grow must never cause a spurious disk-full response.
pub fn capacity(available: u64, required: u64, preferred: u64, extendable: [u64; 2]) -> Capacity {
    let q = growth::QUANTUM;
    let limit = extendable[0].min(extendable[1]) / q;
    let need = required.saturating_sub(available).div_ceil(q);
    let goal = preferred
        .max(required)
        .saturating_sub(available)
        .div_ceil(q);
    if need > limit {
        return Capacity::Full;
    }
    let steps = if goal <= limit { goal } else { need };
    if steps == 0 {
        Capacity::Ready
    } else {
        Capacity::Grow(steps * q)
    }
}

impl Store {
    /// Called only after draining mutations. The caller must measure a fresh
    /// budget after this returns and reauthorize against the new generation.
    pub fn grow_for_writers(
        &mut self,
        base: &Revision,
        area: &str,
        delta: u64,
        held_extents: &BTreeMap<String, u64>,
    ) -> Result<Revision> {
        let pool = &base.pool;
        let l = self.verified_layout(pool)?;
        super::jobs::verify_layout(base, &l)?;
        require(
            l.writers_active.is_none(),
            "drain and verify active writers before growth",
        )?;
        activation::writable(pool, &l)?;
        let a = l
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("missing writer home"))?;
        require(eligible(&l, a), "unsupported writer geometry")?;
        let steps = growth::exact_steps(pool, &l, a, delta, held_extents)?;
        let digest = super::records::digest(&super::records::encode(&(base, &steps))?);
        self.check_loss(pool)?;
        self.begin_job(base, &l, SmartOperation::SmartPoolGrow, &digest, steps)?;
        self.resume_linux(pool)?;
        let result = self.verified_layout(pool)?;
        let head = self
            .history(pool)?
            .tip()
            .cloned()
            .ok_or_else(|| invalid("missing grown head"))?;
        super::jobs::verify_layout(&head, &result)?;
        let grown = result
            .areas
            .iter()
            .find(|x| x.fs_uuid == area)
            .ok_or_else(|| invalid("lost writer home"))?;
        require(
            eligible(&result, grown)
                && a.devices.iter().all(|(id, d)| {
                    grown.devices.get(id).is_some_and(|new| {
                        new.uuid == d.uuid
                            && new.devid == d.devid
                            && Some(new.bytes) == d.bytes.checked_add(delta)
                    })
                }),
            "wrong grown geometry",
        )?;
        let live = activation::probe(pool, &result, grown)?;
        require(
            live.status.writable && live.bindings == grown.devices,
            "grown legs not verified",
        )?;
        self.check_loss(pool)?;
        Ok(head)
    }
}

#[test]
fn automatic_growth_uses_the_last_step_and_preserves_safe_existing_capacity() {
    use Capacity::*;
    let q = growth::QUANTUM;
    assert_eq!(capacity(1, 1, q * 2, [0, q]), Ready);
    assert_eq!(capacity(1, 2, q * 2, [q, 3 * q]), Grow(q));
    assert_eq!(capacity(0, q, q, [q, q]), Grow(q));
    assert_eq!(capacity(0, q + 1, q, [q, 2 * q]), Full);
    assert_eq!(capacity(0, 1, q * 3, [q * 3, q * 3]), Grow(3 * q));
    assert_eq!(capacity(0, u64::MAX, u64::MAX, [u64::MAX; 2]), Full);
}
