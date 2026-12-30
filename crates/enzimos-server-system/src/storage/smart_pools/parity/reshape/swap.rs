//! Read a prepared online replacement. md device numbers survive handover,
//! unlike slot numbers, which both copies share while the copy is running.
use super::super::super::records::Revision;
use super::super::header::{Roles, roles};
use super::super::rebuild;
use super::*;
use std::collections::BTreeMap;
use std::fs;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Swap {
    version: u32,
    base: Revision,
    devices: Vec<usize>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    promoted: bool,
    // Optional extensions follow the known fields in canonical key order.
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

fn assignment(
    devices: &[usize],
    active: &[(usize, usize)],
    retired_peer: Option<usize>,
) -> Result<Option<(usize, usize, bool)>> {
    let mut incoming = None;
    for &(dev, slot) in active {
        if let Some(i) = devices.iter().position(|&n| n == dev) {
            require(i == slot, "original parity slot changed")?;
        } else {
            require(
                incoming.is_none() && slot < devices.len(),
                "ambiguous replacement",
            )?;
            incoming = Some((dev, slot, !active.contains(&(devices[slot], slot))));
        }
    }
    for (slot, &dev) in devices.iter().enumerate() {
        require(
            active.contains(&(dev, slot))
                || retired_peer == Some(slot)
                || incoming.is_some_and(|(_, i, _)| i == slot),
            "missing parity slot evidence",
        )?;
    }
    Ok(incoming)
}

fn newest(peers: &[Roles]) -> Result<&Roles> {
    let latest = peers
        .iter()
        .max_by_key(|h| h.events)
        .ok_or_else(|| invalid("missing replacement peers"))?;
    require(
        peers
            .iter()
            .all(|h| h.events < latest.events || h.active == latest.active),
        "conflicting current replacement roles",
    )?;
    Ok(latest)
}

impl Job {
    // A disputed slot must not expose either candidate. Only unchanged
    // slots recognized by every surviving peer may supply the read-only view.
    pub(in super::super::super) fn read_peers(
        &self,
        store: &Store,
        pool: &str,
        layout: &Layout,
    ) -> Result<bool> {
        let Some(swap) = &self.swap else {
            return Ok(false);
        };
        if !self.failed || self.abandoned {
            return Ok(false);
        }
        let set = &self.before;
        self.check_base(store, pool, layout)?;
        store.check_parity_admitted(pool, &set.home_id)?;
        let md = md_device_path(pool, &set.home_id);
        let dir = mount_path(pool, &set.home_id);
        let mut names = BTreeSet::new();
        let mut headers = vec![];
        for (i, m) in set.members.iter().enumerate() {
            if Some(&m.member_guid) == self.outgoing.as_ref() {
                continue;
            }
            open_member(pool, layout, set, m, false)?;
            let name = dm_name(pool, &m.member_guid, &set.home_id);
            let h = roles(name.clone(), set)?;
            require(
                h.dev == swap.devices[i] && h.features & (2 | 16) == 0,
                "unexpected surviving member",
            )?;
            names.insert(name);
            headers.push((i, h));
        }
        for (slot, h) in &headers {
            require(
                headers.iter().all(|(_, p)| {
                    p.events.abs_diff(h.events) <= 1
                        && p.active.contains(&(h.dev, *slot))
                        && p.active.iter().filter(|(_, r)| r == slot).count() == 1
                }),
                "unproven surviving slot",
            )?;
        }
        if swap.promoted {
            // A saved promotion still excludes the old disk. Only an empty
            // slot on the surviving peers justifies dropping the successor.
            require(
                headers.iter().all(|(_, h)| h.active.len() == headers.len()),
                "successor still assigned",
            )?;
            if Path::new(&md).try_exists().map_err(unavailable)?
                && sys(&md, "array_state")? != "readonly"
            {
                require(
                    !guard::verify_mount_for_teardown(&dir, Some(&set.fs_uuid), Some(&md))?,
                    "replacement still mounted",
                )?;
                // md still lists faulty copies until removal. Neither belongs
                // in the peer-only assembly below.
                let mut teardown = names.clone();
                for m in set
                    .members
                    .iter()
                    .filter(|m| self.displaced(m))
                    .chain(&self.added)
                {
                    let name = dm_name(pool, &m.member_guid, &set.home_id);
                    if guard::verify_dm_identity(&name, Some(&m.dm_uuid), None)? {
                        teardown.insert(name);
                    }
                }
                guard::verified_md_stop(&md, Some(&set.md_uuid), &teardown)?;
            }
        }
        if !Path::new(&md).try_exists().map_err(unavailable)? {
            let uuid = format!("--uuid={}", set.md_uuid);
            let devices: Vec<_> = names.iter().map(|n| format!("/dev/mapper/{n}")).collect();
            let mut args = vec!["--assemble", "--readonly", "--run", &md, &uuid];
            args.extend(devices.iter().map(String::as_str));
            command("mdadm", &args)?;
        }
        let detail = command("mdadm", &["--detail", &md])?;
        guard::validate_md_components(&md, &detail, Some(&set.md_uuid), &names)?;
        require(
            sys(&md, "array_state")? == "readonly" && sys(&md, "degraded")? == "1",
            "unsafe recovery array",
        )?;
        if !guard::verify_mount_for_teardown(&dir, Some(&set.fs_uuid), Some(&md))? {
            super::super::mount_unreplayed(&md, &dir)?;
        }
        require(
            super::super::super::linux::mounted(&dir, &set.fs_uuid, 5)?
                && super::super::super::activation::option(&dir, "ro")?,
            "unexpected recovery mount",
        )?;
        rebuild::note_reading(pool, &set.fs_uuid, Some(rebuild::Reading::Open));
        Ok(true)
    }

    pub(super) fn promoted(&self) -> bool {
        self.swap.as_ref().is_some_and(|s| s.promoted)
    }

    pub(super) fn validate_swap(&self, pool: &str) -> Result<()> {
        let Some(swap) = &self.swap else {
            return Ok(());
        };
        require(
            swap.version == 1
                && swap.base.pool == pool
                && self.change == Change::Replace
                && self.prepared
                && !self.cancelling
                && self.progress.is_none()
                && self.before.state == ParitySetState::Ready
                && self.before.extra_tiers.is_empty()
                && self.before.ready.is_none()
                && !dual(&self.before)
                && swap.devices.len() == self.before.members.len()
                && swap.devices.iter().collect::<BTreeSet<_>>().len() == swap.devices.len()
                && self
                    .outgoing
                    .as_ref()
                    .is_some_and(|id| self.before.has_member(id))
                && self.added.as_ref().is_some_and(|m| {
                    m.verified
                        && Some(&m.member_guid) == self.incoming.as_ref()
                        && !self.before.has_member(&m.member_guid)
                })
                && !(self.abandoned && swap.promoted),
            "invalid online parity replacement",
        )
    }

    pub(super) fn check_base(&self, s: &Store, pool: &str, layout: &Layout) -> Result<()> {
        if let Some(swap) = &self.swap {
            require(
                s.history(pool)?.decided(&swap.base)
                    && !layout
                        .cache_attachments
                        .iter()
                        .any(|c| c.home_id == self.before.home_id),
                "unrelated replacement head",
            )?;
        }
        Ok(())
    }

    // A replacement may need both copies of a slot to survive a different loss.
    pub(super) fn components<'a>(
        &'a self,
        layout: &'a Layout,
    ) -> impl Iterator<Item = &'a ParityMember> {
        self.before
            .members
            .iter()
            .chain(self.added.iter().filter(|_| !self.abandoned))
            .filter(|m| present(layout, m) && !self.displaced(m))
    }

    // mdadm prints R for a shared slot, which ordinary loss admission rejects.
    pub(in super::super::super) fn admit_swap_loss(
        &mut self,
        store: &Store,
        pool: &str,
        layout: &Layout,
        set: &ParitySet,
    ) -> Result<bool> {
        if self.swap.is_none() || !self.holds(set) {
            return Ok(false);
        }
        self.check_base(store, pool, layout)?;
        self.recover_swap(pool, layout)?;
        let target = if self.abandoned {
            set.clone()
        } else {
            self.target()?
        };
        let mut devices = vec![];
        for m in self.components(layout) {
            open_member(pool, layout, set, m, false)?;
            devices.push(mapper(pool, set, m));
        }
        super::super::try_forced(pool, &target, &[(0, devices)])?;
        Ok(true)
    }

    fn displaced(&self, m: &ParityMember) -> bool {
        self.promoted() && self.outgoing.as_ref() == Some(&m.member_guid)
    }

    pub(super) fn recover_swap(&mut self, pool: &str, layout: &Layout) -> Result<()> {
        let swap = self.swap.as_mut().unwrap();
        if swap.promoted || self.abandoned {
            return Ok(());
        }
        let set = &self.before;
        let new = self.added.as_ref().unwrap();
        let read = |m: &ParityMember| {
            open_member(pool, layout, set, m, false)?;
            roles(dm_name(pool, &m.member_guid, &set.home_id), set)
        };
        // A spare may have taken a different failed slot before the swap began.
        let mut successor = None;
        if present(layout, new) {
            open_member(pool, layout, set, new, false)?;
            if !blank(&mapper(pool, set, new))? {
                successor = Some(roles(dm_name(pool, &new.member_guid, &set.home_id), set)?);
            }
        }
        let claimed = successor
            .as_ref()
            .and_then(|h| h.active.iter().find(|(d, _)| *d == h.dev).map(|(_, i)| *i));
        // A displaced disk may still report a partial copy after newer writes.
        let mut peers = Vec::new();
        for (i, m) in set.members.iter().enumerate() {
            if Some(i) == claimed
                || Some(&m.member_guid) == self.outgoing.as_ref()
                || !present(layout, m)
            {
                continue;
            }
            let h = read(m)?;
            require(
                h.dev == swap.devices[i] && h.active.contains(&(h.dev, i)),
                "parity peers disagree",
            )?;
            peers.push(h);
        }
        let latest = newest(&peers)?;
        let roles = &latest.active;
        let disputed = set
            .members
            .iter()
            .position(|m| Some(&m.member_guid) == self.outgoing.as_ref())
            .unwrap();
        require(
            peers.iter().all(|p| {
                latest.events - p.events <= 1 && roles.iter().any(|(dev, _)| *dev == p.dev)
            }),
            "stale replacement peer",
        )?;
        // A failure after handover can erase both assignments. The retired
        // disk then represents the hole and neither copy may join the array.
        if !roles.iter().any(|(_, slot)| *slot == disputed) {
            require(
                roles.len() + 1 == set.members.len()
                    && roles.iter().all(|&(dev, i)| swap.devices[i] == dev),
                "unexpected missing slots",
            )?;
            if !present(layout, new) {
                swap.promoted = true;
            } else if !present(layout, &set.members[disputed]) {
                self.abandoned = true;
            } else {
                return Err(invalid("replacement slot is unassigned"));
            }
            return Ok(());
        }
        require(
            successor
                .as_ref()
                .is_none_or(|h| h.active == *roles || h.events < latest.events),
            "replacement peers disagree",
        )?;
        // An unrelated disk may already be marked faulty on the surviving
        // peers. A gap at the disputed slot never proves who owns it.
        let retired_peer = set.members.iter().position(|m| {
            Some(&m.member_guid) != self.outgoing.as_ref()
                && layout
                    .retired
                    .iter()
                    .any(|d| d.records_guid == m.member_guid)
        });
        let Some((dev, slot, promoted)) = assignment(&swap.devices, roles, retired_peer)? else {
            self.abandoned = true;
            return Ok(());
        };
        let old = &set.members[slot];
        require(
            promoted || Some(&old.member_guid) == self.outgoing.as_ref(),
            "unexpected replacement slot",
        )?;
        if present(layout, new) {
            let h = successor.ok_or_else(|| invalid("missing replacement header"))?;
            require(
                h.dev == dev
                    && h.active.contains(&(dev, slot))
                    && h.events.abs_diff(latest.events) <= 1,
                "replacement identity changed",
            )?;
        } else if !promoted {
            require(present(layout, old), "both copies lost")?;
            self.abandoned = true;
        }
        self.outgoing = Some(old.member_guid.clone());
        swap.promoted = promoted;
        Ok(())
    }
}

impl Array<'_> {
    // mdadm discards the inactive array after a refused dirty start. Keep a
    // private assembly for that case so md can validate the original bitmap
    // and roles. Only md writes metadata. Never force a degraded start.
    pub(super) fn finish_orphan(&self, inactive: bool) -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let set = &self.target;
        let new = self.job.added.as_ref().unwrap();
        let header =
            |m: &ParityMember| roles(dm_name(self.pool, &m.member_guid, &set.home_id), set);
        let h = header(new)?;
        require(
            h.features & (16 | 2) == 16 && h.active.len() == set.members.len(),
            "replacement copy is incomplete",
        )?;
        let mut devices = vec![];
        for (i, m) in set.members.iter().enumerate() {
            if inactive {
                let peer = header(m)?;
                require(
                    peer.events == h.events
                        && peer.active == h.active
                        && h.active.contains(&(peer.dev, i))
                        && peer.features == if m == new { 17 } else { 1 },
                    "unproven replacement slot",
                )?;
            }
            let dev = fs::metadata(mapper(self.pool, set, m))
                .map_err(unavailable)?
                .rdev();
            devices.push((libc::major(dev), libc::minor(dev), m == new));
        }
        let name = format!("md_swap-{}", &set.home_id[..8]);
        let private = format!("/dev/{name}");
        let md = if inactive { &private } else { &self.md };
        let root = if inactive {
            fs::write("/sys/module/md_mod/parameters/new_array", &name).map_err(unavailable)?;
            Path::new("/sys/block").join(name).join("md")
        } else {
            require(
                sys(md, "degraded")? == "1" && sys(md, "sync_action")? == "idle",
                "replacement still busy",
            )?;
            rebuild::sysfs(md, "")?
        };
        let write = |key: &str, val: &str| fs::write(root.join(key), val).map_err(unavailable);
        let recover = || {
            if inactive {
                write("metadata_version", "1.2")?;
                for (major, minor, _) in &devices {
                    write("new_dev", &format!("{major}:{minor}"))?;
                }
                // The first start asks md to load and validate the on-disk roles.
                if write("array_state", "active").is_ok() {
                    return wait(md, 0);
                }
                require(
                    sys(md, "array_state")? == "inactive",
                    "unexpected array state",
                )?;
            }
            let mut flag = None;
            for (i, (_, minor, incoming)) in devices.iter().enumerate() {
                let key = format!("dev-dm-{minor}");
                let state = format!("{key}/state");
                let flags = sys(md, &state)?;
                let has = |flag| flags.split(',').any(|s| s == flag);
                require(
                    sys(md, &format!("{key}/slot"))? == i.to_string()
                        && has("in_sync")
                        && has("replacement") == *incoming,
                    "incomplete orphan",
                )?;
                if *incoming {
                    flag = Some(state);
                }
            }
            if !inactive {
                write("array_state", "inactive")?;
            }
            write(
                &flag.ok_or_else(|| invalid("missing replacement"))?,
                "-replacement",
            )?;
            write("array_state", "active")?;
            wait(md, 0)
        };
        if inactive {
            recover().and(write("array_state", "clear"))
        } else {
            recover()?;
            self.detail()?;
            Ok(())
        }
    }

    // An older peer can still report a shared slot after promotion or withdrawal.
    pub(super) fn refresh_swap_roles(&self) -> Result<()> {
        let md = &self.md;
        let bare = sys(md, "consistency_policy")? == "resync";
        let mut rewrite = bare;
        for (slot, m) in self.target.members.iter().enumerate() {
            require(
                self.contains(&m.member_guid)? == Some(Some(slot)),
                "expected slot is not active",
            )?;
            if !bare {
                let name = dm_name(self.pool, &m.member_guid, &self.target.home_id);
                let roles = roles(name, &self.target)?;
                rewrite |= roles.active.len() > self.target.members.len();
            }
        }
        if rewrite {
            super::super::protection::unprotect(md, || {
                Err(invalid("unexpected replacement policy"))
            })?;
            command("mdadm", &["--grow", md, "--bitmap=internal"])?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn peers_distinguish_partial_copy_handover_and_spare_recovery() {
        let peer = |events, dev| Roles {
            events,
            dev: 1,
            features: 1,
            active: vec![(dev, 0)],
        };
        for pair in [[peer(4, 0), peer(5, 3)], [peer(5, 3), peer(4, 0)]] {
            assert_eq!(newest(&pair).unwrap().active, [(3, 0)]);
        }
        assert!(newest(&[peer(5, 0), peer(5, 3)]).is_err());
        let decide = |roles: &[(usize, usize)]| assignment(&[4, 0, 1], roles, None);
        assert_eq!(
            decide(&[(4, 0), (0, 1), (1, 2), (2, 0)]).unwrap(),
            Some((2, 0, false))
        );
        assert_eq!(
            decide(&[(0, 1), (1, 2), (2, 0)]).unwrap(),
            Some((2, 0, true))
        );
        assert_eq!(
            decide(&[(4, 0), (1, 2), (2, 1)]).unwrap(),
            Some((2, 1, true))
        );
        assert!(decide(&[(0, 1), (1, 2)]).is_err());
        assert_eq!(
            assignment(&[4, 0, 1], &[(0, 1), (2, 0)], Some(2)).unwrap(),
            Some((2, 0, true))
        );
        assert!(assignment(&[4, 0, 1], &[(0, 1)], Some(2)).is_err());
    }
}
