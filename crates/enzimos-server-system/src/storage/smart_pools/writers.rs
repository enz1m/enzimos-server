//! Exclusive per-pool writer admission. No client chooses a device or job.
pub mod admission;
pub mod budget;
pub mod channel;
pub mod cohort;
pub mod request;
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

impl Store {
    fn persist_epoch(
        &mut self,
        base: &Revision,
        layout: &Layout,
        active: Option<(String, String)>,
    ) -> Result<Revision> {
        super::jobs::verify_layout(base, layout)?;
        self.check_loss(&base.pool)?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(super::RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let mut next = layout.clone();
        next.writers_active = active;
        let digest =
            super::records::digest(&super::records::encode(&(base, &next.writers_active))?);
        let revision = self.commit(
            &base.pool,
            Some(base),
            SmartOperation::SmartPoolJobControl,
            &digest,
            &next,
            &disks,
        )?;
        for disk in &disks {
            disk.sync()?;
        }
        drop(disks);
        // Re-open by identity and require every member's decided body,
        // not just a successful local journal append.
        let observed = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(&revision, &observed)?;
        require(*observed == next, "writer epoch readback differs")?;
        self.check_loss(&base.pool)?;
        Ok(revision)
    }

    /// The caller holds exclusive admission. Do not dispatch even a CREATE
    /// disposition until this returns a fresh, fully witnessed revision.
    pub fn open_writer_epoch(&mut self, base: &Revision, area: &str) -> Result<Revision> {
        let layout = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(base, &layout)?;
        require(
            layout.writers_active.is_none(),
            "writer reconciliation required",
        )?;
        activation::writable(&base.pool, &layout)?;
        let home = layout
            .areas
            .iter()
            .find(|a| a.fs_uuid == area)
            .ok_or_else(|| invalid("missing writer home"))?;
        require(eligible(&layout, home), "unqualified writer layout")?;
        let live = activation::probe(&base.pool, &layout, home)?;
        require(
            live.status.writable && live.bindings == home.devices,
            "unverified writer legs",
        )?;
        self.persist_epoch(base, &layout, Some((super::nonce()?, area.to_owned())))
    }

    /// Verification is deliberately offline. The broker drains before
    /// acquiring Store. A failed barrier, stale replica or ambiguous scrub
    /// must leave the open decision intact, even if both devices returned.
    fn verify_writer_epoch(&mut self, base: &Revision, observed: u64) -> Result<Revision> {
        use super::linux::{command, mounted};
        let layout = self.verified_layout(&base.pool)?;
        super::jobs::verify_layout(base, &layout)?;
        require(
            layout.writers_active.is_some() && !activation::degraded(&layout),
            "no complete writer cohort",
        )?;
        for folder in &layout.folders {
            require(
                super::linux::inactive(&folder.id)?,
                "folder still published",
            )?;
        }
        let mut checked = 0;
        for a in &layout.areas {
            let root = activation::path(&base.pool, &a.fs_uuid);
            require(
                mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
                "verification requires offline read-only areas",
            )?;
            if !eligible(&layout, a)
                || !layout
                    .writers_active
                    .as_ref()
                    .is_some_and(|(_, id)| *id == a.fs_uuid)
            {
                continue;
            }
            let checkpoint = || -> Result<(u64, String)> {
                let live = activation::probe(&base.pool, &layout, a)?;
                require(
                    live.status.writable && live.bindings == a.devices,
                    "unverified recovery legs",
                )?;
                let mut generation = None;
                for member in layout
                    .members
                    .iter()
                    .filter(|m| a.legs.contains(&m.records_guid))
                {
                    super::linux::open_pv(member)?
                        .sync_all()
                        .map_err(super::unavailable)?;
                    let lv = activation::lv_path(&base.pool, member, &a.fs_uuid);
                    let sb = command("btrfs", &["inspect-internal", "dump-super", &lv])?;
                    let (devid, uuid) = activation::super_identity(&sb, &a.fs_uuid)?;
                    require(
                        a.devices
                            .get(&member.records_guid)
                            .is_some_and(|d| d.devid == devid && d.uuid == uuid),
                        "recovery device changed",
                    )?;
                    let g = super::growth::field(&sb, "generation")?;
                    require(
                        g > 0 && generation.replace(g).is_none_or(|old| old == g),
                        "writer replicas disagree",
                    )?;
                    require(
                        super::growth::field(&sb, "log_root")? == 0,
                        "pending log requires offline recovery",
                    )?;
                }
                command("btrfs", &["device", "stats", "-c", &root])?;
                let mount_id = command("findmnt", &["-rn", "-o", "ID", "--mountpoint", &root])?;
                require(
                    mounted(&root, &a.fs_uuid, 5)? && activation::option(&root, "ro")?,
                    "recovery mount changed",
                )?;
                Ok((
                    generation.ok_or_else(|| invalid("missing writer generation"))?,
                    mount_id,
                ))
            };
            let before = checkpoint()?;
            super::pause("writer-verify");
            command("btrfs", &["scrub", "start", "-B", "-r", &root])?;
            require(
                super::linux::clean_scrub(&command("btrfs", &["scrub", "status", &root])?),
                "writer verification incomplete",
            )?;
            require(
                checkpoint()? == before,
                "writer checkpoint changed during verification",
            )?;
            self.check_loss(&base.pool)?;
            checked += 1;
        }
        require(checked != 0, "no qualified writer replicas")?;
        require(
            cohort::offline_generation(&base.pool)? == observed,
            "loss during writer verification",
        )?;
        let closed = self.persist_epoch(base, &layout, None)?;
        require(
            cohort::offline_generation(&base.pool)? == observed,
            "loss during writer closure",
        )?;
        Ok(closed)
    }
}

impl Store {
    /// At service start an open epoch is not a clean boot, even if the
    /// watcher never got to record the incident. Verify before remounting.
    pub fn activate_at_start(&mut self, pool: &str) -> Result<()> {
        let result = self.recover_writers(pool);
        if result.is_err() {
            activation::protect_areas(pool)?;
        }
        result
    }

    fn recover_writers(&mut self, pool: &str) -> Result<()> {
        // A service crash can leave readiness units and subvolume mounts
        // alive. Even a failed reconciliation must not reuse those exports.
        let observed = cohort::offline_generation(pool);
        let stopped = super::readiness::stop_pool(pool);
        self.activate(pool, false)?;
        stopped?;
        let observed = observed?;
        if let super::Assembly::Ready { revision, layout } = self.reconcile(pool)?
            && layout.writers_active.is_some()
        {
            super::readiness::detach_folders(&layout)?;
            self.verify_writer_epoch(&revision, observed)?;
            for a in &layout.areas {
                let root = activation::path(pool, &a.fs_uuid);
                require(
                    super::linux::mounted(&root, &a.fs_uuid, 5)?
                        && activation::option(&root, "ro")?,
                    "recovery mount changed",
                )?;
                super::linux::command("umount", &[&root])?;
            }
            self.activate(pool, false)?;
        }
        Ok(())
    }
}
