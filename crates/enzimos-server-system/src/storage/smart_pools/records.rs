//! Strict wire format. Struct field order and ordered collections are
//! part of the encoding. Reject noncanonical forms, including duplicate keys.
use super::{Result, invalid, newer, require};
use crate::operation::valid_id;
use crate::storage::{erase, pools::PlannedDisk, valid_name};
use enzimos_server_protocol::{SmartGrant, SmartPreset};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Released servers read exactly 4, and after going back to a restore point
/// they meet what a newer version wrote. They tell that only by a `min_reader`
/// above their own, anywhere in a record or journal entry. So a new form must
/// carry it, and keep the magic, the checksums and the header's place. Keep
/// reading 4, and write a new form only once no older system can come back.
pub(super) const VERSION: u32 = 4;
pub(super) const MAX_BODY: usize = 8 << 20;
pub(super) const MAX_EPOCH: u64 = (1 << 53) - 1;

pub(super) fn digest(b: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(b))
}

pub(super) fn encode<T: Serialize>(v: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(v).map_err(invalid)
}

pub(super) fn decode<T: DeserializeOwned + Serialize>(raw: &[u8]) -> Result<T> {
    let strict = || {
        let v = serde_json::from_slice(raw).map_err(invalid)?;
        require(encode(&v)? == raw, "noncanonical record")?;
        Ok(v)
    };
    strict().map_err(|e| if is_newer(raw) { newer() } else { e })
}

pub(super) fn is_newer(raw: &[u8]) -> bool {
    use serde_json::Value;
    fn above(v: &Value) -> bool {
        match v {
            Value::Object(fields) => fields.iter().any(|(name, v)| {
                name == "min_reader" && v.as_u64().is_some_and(|n| n > VERSION.into()) || above(v)
            }),
            Value::Array(all) => all.iter().any(above),
            _ => false,
        }
    }
    serde_json::from_slice(raw).is_ok_and(|v| above(&v))
}

pub(super) fn hash(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

pub(super) fn guid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || matches!(b, b'a'..=b'f'),
        })
        && s != "00000000-0000-0000-0000-000000000000"
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub disk: PlannedDisk,
    pub records_guid: String,
    pub data_guid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub luks: Option<super::crypto::Container>,
    pub pv_uuid: String,
    pub vg_uuid: String,
}

impl Member {
    pub(super) fn validate(&self) -> Result<()> {
        if let Some(c) = &self.luks {
            c.validate()?;
        }
        let d = &self.disk;
        erase::stable_path(d)?;
        require(
            !d.id.is_empty()
                && d.id.len() <= 256
                && d.by_id.len() <= 300
                && d.model.len() <= 256
                && d.serial.len() <= 256
                && d.size_bytes > 64 << 20,
            "invalid disk identity",
        )?;
        require(
            guid(&self.records_guid)
                && guid(&self.data_guid)
                && self.records_guid != self.data_guid,
            "invalid partition identity",
        )?;
        for id in [&self.pv_uuid, &self.vg_uuid] {
            require(
                id.len() == 38
                    && id.bytes().enumerate().all(|(i, b)| {
                        if matches!(i, 6 | 11 | 16 | 21 | 26 | 31) {
                            b == b'-'
                        } else {
                            b.is_ascii_alphanumeric()
                        }
                    }),
                "invalid LVM identity",
            )?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub devid: u64,
    pub uuid: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub devices: std::collections::BTreeMap<String, Device>,
    pub fs_uuid: String,
    pub preset: SmartPreset,
    /// Partition GUIDs in leg order. A fenced leg remains here until rebuilt.
    pub legs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<super::policy::LayoutPolicy>,
    /// Present only on new-format Safe areas. Legacy readers see a newer record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub striped: Option<StripedSafe>,
    /// Set when this btrfs area is a dedicated per-folder home (hybrid isolation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_folder: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct StripedSafe {
    min_reader: u32,
}

impl StripedSafe {
    pub(super) fn new() -> Self {
        Self { min_reader: 5 }
    }
}

impl Area {
    pub(super) fn striped(&self) -> bool {
        self.striped.is_some()
    }

    pub(super) fn validate_striped(&self) -> Result<()> {
        let Some(marker) = &self.striped else {
            return Ok(());
        };
        let ids: BTreeSet<_> = self.devices.values().map(|d| d.devid).collect();
        let uuids: BTreeSet<_> = self.devices.values().map(|d| &d.uuid).collect();
        require(
            marker.min_reader == 5
                && self.preset == SmartPreset::Safe
                && (3..=32).contains(&self.legs.len())
                && self.devices.len() == self.legs.len()
                && ids.len() == self.legs.len()
                && !ids.contains(&0)
                && uuids.len() == self.legs.len()
                && self.legs.iter().all(|l| self.devices.contains_key(l))
                && self.devices.values().all(|d| guid(&d.uuid) && d.bytes > 0)
                && self.devices.values().map(|d| d.bytes).min()
                    == self.devices.values().map(|d| d.bytes).max()
                && self.policy.as_ref().is_none_or(|p| {
                    matches!(p.recipe, super::policy::Recipe::Copies { n: 2 }) && p.cache.is_none()
                }),
            "invalid striped Safe area",
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ParitySetState {
    Initialising,
    Ready,
    DirtyDegraded,
    Frozen,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParityMember {
    pub member_guid: String,
    pub lv_uuid: String,
    pub dm_uuid: String,
    pub provided_data_sectors: u64,
    pub sector_size: u32,
    pub tag_size: u32,
    pub journal_size: u64,
    pub verified: bool,
    #[serde(skip)]
    pub absent: Absent,
}

/// Whether the pool goes on without this part. It follows from the retired
/// members, so it is neither recorded nor compared.
#[derive(Clone, Copy, Debug, Default)]
pub struct Absent(pub(super) bool);
impl PartialEq for Absent {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Absent {}

pub(super) fn present(members: &[ParityMember]) -> usize {
    members.iter().filter(|m| !m.absent.0).count()
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TierKind {
    Raid5Ppl,
    Raid1Mirror,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParityTier {
    pub tier_index: u32,
    pub kind: TierKind,
    pub md_uuid: String,
    pub devid: u64,
    pub data_offset_sectors: u64,
    pub chunk_bytes: u64,
    pub member_bytes: u64,
    pub state: ParitySetState,
    pub members: Vec<ParityMember>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParitySet {
    pub home_id: String,
    pub md_uuid: String,
    pub fs_uuid: String,
    pub data_offset_sectors: u64,
    pub chunk_bytes: u64,
    pub member_bytes: u64,
    pub state: ParitySetState,
    pub policy: super::policy::LayoutPolicy,
    pub members: Vec<ParityMember>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_tiers: Vec<ParityTier>,
    /// Only while its volumes are still being erased behind this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ready: Option<super::ready::Ready>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marks: Option<super::checksums::Marks>,
}

impl ParitySet {
    pub fn is_spanned(&self) -> bool {
        !self.extra_tiers.is_empty()
    }

    pub fn tier_count(&self) -> usize {
        1 + self.extra_tiers.len()
    }

    pub fn total_slice_count(&self) -> usize {
        self.groups().map(|(_, g)| g.len()).sum()
    }

    pub fn supports_spanning(&self) -> bool {
        matches!(self.policy.recipe, super::policy::Recipe::Parity { p: 1 })
    }

    pub fn next_tier_index(&self) -> u32 {
        self.extra_tiers
            .iter()
            .map(|t| t.tier_index)
            .max()
            .unwrap_or(0)
            + 1
    }

    /// Every disk group of the set with its tier index. `members` alone is
    /// only the first one.
    pub fn groups(&self) -> impl Iterator<Item = (u32, &[ParityMember])> {
        std::iter::once((0, self.members.as_slice())).chain(
            self.extra_tiers
                .iter()
                .map(|t| (t.tier_index, t.members.as_slice())),
        )
    }

    pub(super) fn absent(&self) -> BTreeSet<String> {
        self.groups()
            .flat_map(|(_, g)| g)
            .filter(|m| m.absent.0)
            .map(|m| m.member_guid.clone())
            .collect()
    }

    pub(super) fn dual(&self) -> bool {
        matches!(self.policy.recipe, super::policy::Recipe::Parity { p: 2 })
    }

    pub fn has_member(&self, member_guid: &str) -> bool {
        self.groups()
            .any(|(_, g)| g.iter().any(|m| m.member_guid == member_guid))
    }

    pub fn has_member_in(&self, lost: &[String]) -> bool {
        self.groups()
            .any(|(_, g)| g.iter().any(|m| lost.contains(&m.member_guid)))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub id: String,
    pub subvolume_id: u64,
    pub subvolume_uuid: String,
    pub created: i64,
    /// The kinds of the schedule that took it. Empty when a person did.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub automatic: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_versions: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snapshots: Vec<Snapshot>,
    pub retained_from: Option<String>,
    pub id: String,
    pub name: String,
    pub area: String,
    pub subvolume_id: u64,
    pub subvolume_uuid: String,
    pub grants: Vec<SmartGrant>,
    pub retained_until: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    /// Set on all members before dispatch. Ordinary changes carry it forward.
    /// Old readers reject the unknown field instead of mounting an uncertain pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writers_active: Option<(String, String)>,
    /// Per-home active SMB writer epochs (`fs_uuid -> epoch`). Allows concurrent
    /// editing of multiple qualified homes within the same Smart Pool while keeping
    /// `writers_active` populated whenever any writer cohort is open.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub active_writer_homes: BTreeMap<String, String>,
    pub name: String,
    pub members: Vec<Member>,
    /// Removed identities never become current by reappearing.
    pub retired: Vec<Member>,
    pub areas: Vec<Area>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parity_sets: Vec<ParitySet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fast_mirrors: Vec<super::ssd_tier::FastMirrorRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cache_attachments: Vec<super::ssd_tier::CacheAttachmentRecord>,
    pub folders: Vec<Folder>,
    /// What this server knows beyond the records. Never written to the disks.
    #[serde(skip)]
    pub(super) local: Local,
}

/// While a required disk is missing nothing can be recorded on all members, so
/// writer epochs opened meanwhile are kept by the server alone.
#[derive(Clone, Debug, Default)]
pub(super) struct Local {
    /// Runtime mount namespace for checking the current striped chunk tree.
    pub(super) pool: Option<String>,
    /// Required members that are missing or not yet proven after coming back.
    pub(super) missing: BTreeSet<String>,
    /// Homes whose file system has to pass a check before anyone writes to it.
    pub(super) damaged: BTreeSet<String>,
    /// Homes whose newest files are on a missing member.
    pub(super) outdated: BTreeSet<String>,
    /// Fast mirrors that a new side is being copied to.
    pub(super) rebuilding: BTreeSet<String>,
    /// Fast mirrors that stay closed until what was saved before a power cut
    /// could be read, or until the owner chose a side.
    pub(super) closed: BTreeSet<String>,
    /// Homes whose write-back cache is complete on the SSD that is left.
    pub(super) cache_complete: BTreeSet<String>,
    /// Homes that can go on with one SSD of their cache once the other one is
    /// given up, and whether it surely has every save.
    pub(super) cache_waiting: BTreeMap<String, bool>,
    /// Epochs opened while a member was missing.
    pub(super) opened: BTreeMap<String, String>,
    /// Epochs whose disks this process has verified since they were left open.
    pub(super) verified: BTreeSet<String>,
    /// Parity storage by home whose part on this member is being filled again.
    /// Until that is done, the member counts as missing there.
    pub(super) filling: BTreeMap<String, String>,
}
impl PartialEq for Local {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Local {}

impl Layout {
    /// Add what the records don't say.
    pub(super) fn complete(&mut self, local: Local) {
        self.local = local;
        for set in &mut self.parity_sets {
            let filled = self.local.filling.get(&set.home_id);
            let tiers = set.extra_tiers.iter_mut().flat_map(|t| &mut t.members);
            for m in set.members.iter_mut().chain(tiers) {
                m.absent.0 = filled == Some(&m.member_guid)
                    || self.retired.iter().any(|r| r.records_guid == m.member_guid);
            }
        }
    }

    /// Removed members that nothing in this pool refers to any more. A lost
    /// member stays out of this list until its files are restored elsewhere.
    pub(super) fn released(&self) -> Vec<String> {
        self.retired
            .iter()
            .map(|m| m.records_guid.clone())
            .filter(|id| !super::topology::member_in_use(self, id))
            .collect()
    }

    pub(super) fn lost(&self, member: &str) -> bool {
        self.local.missing.contains(member) || self.retired.iter().any(|m| m.records_guid == member)
    }

    /// Whether a disk this home needs for full protection is missing or its set
    /// or file system is damaged.
    pub(super) fn home_degraded(&self, fs_uuid: &str) -> bool {
        self.home_closed(fs_uuid)
            || self.home_stored_on(fs_uuid, |member| self.lost(member))
            || self.filling(fs_uuid)
    }

    pub(super) fn filling(&self, fs_uuid: &str) -> bool {
        let mut sets = self.parity_sets.iter().filter(|p| p.fs_uuid == fs_uuid);
        sets.any(|p| self.local.filling.contains_key(&p.home_id))
    }

    /// Whether a folder waits for a disk to be replaced or to come back.
    pub(super) fn lacks_disk(&self) -> bool {
        self.homes()
            .filter(|home| !self.home_given_up(home))
            .any(|home| self.home_stored_on(home, |member| self.lost(member)))
    }

    /// Whether nobody may save here for now. A home that goes on without a lost
    /// disk is degraded but not closed.
    pub(super) fn home_closed(&self, fs_uuid: &str) -> bool {
        self.home_held(fs_uuid)
            || self.areas.iter().any(|a| {
                a.fs_uuid == fs_uuid
                    && a.striped()
                    && a.legs.iter().filter(|m| self.lost(m)).count() > 1
            })
            || !self.home_readable(fs_uuid, |member| self.lost(member))
            || self.home_waits(fs_uuid)
            || self
                .parity_sets
                .iter()
                .filter(|p| p.fs_uuid == fs_uuid)
                .any(|p| {
                    p.state != ParitySetState::Ready
                        || p.extra_tiers
                            .iter()
                            .any(|t| t.state != ParitySetState::Ready)
                })
            || self.fast_mirrors.iter().any(|f| {
                f.fs_uuid == fs_uuid
                    && (f.degraded_writer_epoch || self.local.closed.contains(&f.home_id))
            })
    }

    /// Whether a power cut while a disk is missing can't damage older files.
    /// Double parity has no log for that. A Fast mirror keeps no proof of which
    /// side is newer, unless somebody chose to save on one.
    pub(super) fn saves_without_disk(&self, fs_uuid: &str) -> bool {
        self.areas.iter().any(|a| a.fs_uuid == fs_uuid)
            || self
                .parity_sets
                .iter()
                .any(|p| p.fs_uuid == fs_uuid && !p.dual())
            || self
                .fast_mirrors
                .iter()
                .any(|f| f.fs_uuid == fs_uuid && self.saves_on_one_side(f))
    }

    /// A home that goes on without a lost disk, but only for reading.
    pub(super) fn home_waits(&self, fs_uuid: &str) -> bool {
        self.home_stored_on(fs_uuid, |member| self.lost(member))
            && !self.saves_without_disk(fs_uuid)
    }

    /// Members of every redundancy group in this home, with the number of them
    /// it can lose.
    fn groups(&self, fs_uuid: &str) -> Vec<(Vec<&str>, usize)> {
        let mut groups = Vec::new();
        for a in self.areas.iter().filter(|a| a.fs_uuid == fs_uuid) {
            let legs: Vec<&str> = a.legs.iter().map(String::as_str).collect();
            // Wider mirrors spread their copies, they don't add any.
            let spare = match a.preset {
                SmartPreset::Fast => 0,
                SmartPreset::Safe => 1,
                SmartPreset::SuperSafe => 2,
            };
            groups.push((legs, spare));
        }
        for p in self.parity_sets.iter().filter(|p| p.fs_uuid == fs_uuid) {
            let spare = match p.policy.recipe {
                super::policy::Recipe::Parity { p } => usize::from(p),
                _ => 1,
            };
            let filled = self.local.filling.get(&p.home_id);
            let tiers = p.extra_tiers.iter().map(|t| (&t.members, 1));
            for (members, spare) in std::iter::once((&p.members, spare)).chain(tiers) {
                let all = members.iter().map(|m| &m.member_guid);
                let used: Vec<&str> = (all.filter(|m| Some(*m) != filled))
                    .map(String::as_str)
                    .collect();
                let spare = spare.saturating_sub(members.len() - used.len());
                groups.push((used, spare));
            }
        }
        groups
    }

    /// Keep a group that lost every copy in the same incident until its
    /// last disk returns. An early arrival cannot speak for the others.
    pub(super) fn lost_together(&self) -> impl Iterator<Item = Vec<&str>> {
        let groups = self
            .homes()
            .filter(|home| !self.home_given_up(home))
            .flat_map(|home| self.groups(home).into_iter().map(|(g, _)| g));
        let mirrors = self
            .fast_mirrors
            .iter()
            .filter(|fm| !self.home_given_up(&fm.fs_uuid))
            .map(|fm| {
                fm.ssd_side
                    .iter()
                    .chain(&fm.hdd_side)
                    .map(String::as_str)
                    .collect()
            });
        groups
            .chain(mirrors)
            .filter(|g| g.len() > 1 && g.iter().all(|m| self.local.missing.contains(*m)))
    }

    /// Whether one more lost disk would take files of this home with it.
    pub(super) fn home_exposed(&self, fs_uuid: &str) -> bool {
        self.groups(fs_uuid).iter().any(|(members, spare)| {
            let lost = members.iter().filter(|m| self.lost(m)).count();
            lost > 0 && lost >= *spare
        }) || self.home_stored_on(fs_uuid, |m| self.lost(m))
            && self.fast_mirrors.iter().any(|f| f.fs_uuid == fs_uuid)
    }

    pub(super) fn home_covered(&self, fs_uuid: &str) -> bool {
        !self.home_degraded(fs_uuid) && self.groups(fs_uuid).iter().all(|(_, spare)| *spare > 0)
    }

    /// Whether these members hold a part of the home, its cache included.
    pub(super) fn home_uses(&self, fs_uuid: &str, lost: impl Fn(&str) -> bool) -> bool {
        self.home_stored_on(fs_uuid, &lost)
            || self
                .caches(fs_uuid)
                .any(|c| c.cache_members.iter().any(|m| lost(m)))
    }

    pub(super) fn home_stored_on(&self, fs_uuid: &str, lost: impl Fn(&str) -> bool) -> bool {
        self.groups(fs_uuid)
            .iter()
            .any(|(members, _)| members.iter().any(|m| lost(m)))
            || self
                .fast_mirrors
                .iter()
                .filter(|f| f.fs_uuid == fs_uuid)
                .any(|f| f.ssd_side.iter().chain(&f.hdd_side).any(|m| lost(m)))
    }

    pub(super) fn caches(
        &self,
        fs_uuid: &str,
    ) -> impl Iterator<Item = &super::ssd_tier::CacheAttachmentRecord> {
        let bare = fs_uuid.replace('-', "");
        let parity = self.parity_sets.iter().find(|p| p.fs_uuid == fs_uuid);
        self.cache_attachments.iter().filter(move |c| {
            c.home_id == bare
                || c.home_id == fs_uuid
                || parity.is_some_and(|p| p.home_id == c.home_id)
        })
    }

    pub(super) fn cache_lost(&self, home_id: &str) -> bool {
        self.cache_attachments
            .iter()
            .filter(|c| c.home_id == home_id && !self.local.cache_complete.contains(home_id))
            .any(|c| {
                c.cache_members
                    .iter()
                    .any(|m| self.local.missing.contains(m))
            })
    }

    /// Whether the other disks have a part of everything in this home.
    pub(super) fn home_complete(&self, fs_uuid: &str, lost: impl Fn(&str) -> bool) -> bool {
        if let Some(a) = self
            .areas
            .iter()
            .find(|a| a.fs_uuid == fs_uuid && a.striped())
        {
            // One failure cannot remove both sides of any validated pair.
            // A second one needs current evidence, even for narrow chunks.
            if a.legs.iter().filter(|id| lost(id)).count() > 1 {
                let Some(pool) = self.local.pool.as_deref() else {
                    return false;
                };
                let present = a.legs.iter().filter(|m| !lost(m)).cloned().collect();
                return super::activation::striped_readable(pool, a, &present);
            }
        }
        self.groups(fs_uuid)
            .iter()
            .all(|(members, spare)| members.iter().filter(|m| lost(m)).count() <= *spare)
            && self
                .fast_mirrors
                .iter()
                .filter(|f| f.fs_uuid == fs_uuid)
                .all(|f| !f.ssd_side.iter().any(|m| lost(m)) || !f.hdd_side.iter().any(|m| lost(m)))
    }

    /// Whether the owner gave up more disks than this home can do without. No
    /// repair brings it back, so it must not hold up the others.
    pub(super) fn home_given_up(&self, fs_uuid: &str) -> bool {
        // An offline or incomplete tree is never proof of permanent loss.
        // Keep striped homes in repair, including when a pair is missing.
        if self
            .areas
            .iter()
            .any(|a| a.fs_uuid == fs_uuid && a.striped())
        {
            return false;
        }
        !self.home_complete(fs_uuid, |m| {
            self.retired.iter().any(|r| r.records_guid == m)
        })
    }

    /// Whether anything is wrong besides folders that no repair brings back.
    pub(super) fn needs_repair(&self) -> bool {
        self.homes().any(|home| {
            let settled = self.home_given_up(home)
                && !self.filling(home)
                && !self.home_uses(home, |m| self.local.missing.contains(m));
            self.home_degraded(home) && !settled
        })
    }

    /// Whether every file of this home can still be read without these members.
    pub(super) fn home_readable(&self, fs_uuid: &str, lost: impl Fn(&str) -> bool) -> bool {
        self.home_complete(fs_uuid, lost)
            && !self
                .caches(fs_uuid)
                .any(|c| self.cache_lost(&c.home_id) && !c.exclusively_write_through())
            && !self.local.outdated.contains(fs_uuid)
    }

    /// The disks as the page shows them, those that left the pool included.
    pub(super) fn disk_names<'a>(&self, members: impl Iterator<Item = &'a str>) -> String {
        let names: Vec<String> = members
            .filter_map(|g| {
                let mut known = self.members.iter().chain(&self.retired);
                known.find(|m| m.records_guid == g)
            })
            .map(|m| format!("{} ({})", m.disk.model, m.disk.serial))
            .collect();
        names.join(", ")
    }

    pub(super) fn folder_names(&self, fs_uuid: &str) -> String {
        let folders = self.folders.iter();
        let names: Vec<String> = folders
            .filter(|f| f.area == fs_uuid && f.retained_until.is_none())
            .map(|f| format!("“{}”", f.name))
            .collect();
        names.join(", ")
    }

    /// Whether a cache of this home that only held copies loses an SSD.
    pub(super) fn lost_only_copies(&self, fs_uuid: &str, lost: &BTreeSet<String>) -> bool {
        self.caches(fs_uuid).any(|c| {
            matches!(
                c.ownership,
                super::ssd_tier::CacheOwnership::Attached { .. }
            ) && c.exclusively_write_through()
                && c.cache_members.iter().any(|m| lost.contains(m))
        })
    }

    /// Whether only the SSD of this cache is gone, after it was taken out of use
    /// with every save on the other disks.
    pub(super) fn lost_only_unused_cache(
        &self,
        home_id: &str,
        generation: u64,
        lost: &BTreeSet<String>,
    ) -> bool {
        use super::{policy::CacheMode, ssd_tier::CacheOwnership};

        !self.lacks_disk()
            && self.cache_attachments.iter().any(|c| {
                c.home_id == home_id
                    && c.attachment_generation == generation
                    && lost.is_subset(&c.cache_members)
                    && match &c.ownership {
                        CacheOwnership::CleanHandoff {
                            attachment_generation,
                            origin_uuid,
                        } => *attachment_generation == generation && *origin_uuid == c.origin_uuid,
                        CacheOwnership::Bypassed { .. } => c.mode == CacheMode::WriteThrough,
                        _ => false,
                    }
            })
    }

    /// Whether saves that only the cache holds would be gone without these members.
    pub(super) fn cached_saves_lost(&self, fs_uuid: &str, lost: impl Fn(&str) -> bool) -> bool {
        self.caches(fs_uuid).any(|c| {
            c.mode == super::policy::CacheMode::WriteBack && c.cache_members.iter().all(|m| lost(m))
        })
    }

    /// Whether this home may only be read, without touching its proof or its log.
    pub(super) fn home_held(&self, fs_uuid: &str) -> bool {
        self.local.damaged.contains(fs_uuid)
            || self.home_uses(fs_uuid, |m| self.local.missing.contains(m))
    }

    pub(super) fn homes(&self) -> impl Iterator<Item = &str> {
        self.areas
            .iter()
            .map(|a| a.fs_uuid.as_str())
            .chain(self.parity_sets.iter().map(|p| p.fs_uuid.as_str()))
            .chain(self.fast_mirrors.iter().map(|f| f.fs_uuid.as_str()))
    }

    pub fn has_home_fs_uuid(&self, fs_uuid: &str) -> bool {
        self.areas.iter().any(|a| a.fs_uuid == fs_uuid)
            || self.parity_sets.iter().any(|p| p.fs_uuid == fs_uuid)
            || self.fast_mirrors.iter().any(|f| f.fs_uuid == fs_uuid)
    }

    pub fn has_active_writers(&self) -> bool {
        !self.active_writer_home_ids().is_empty()
    }

    /// Homes that must be verified before anyone writes to them again. A home
    /// with a missing disk has to wait for its repair.
    pub(super) fn unverified_homes(&self) -> BTreeSet<String> {
        let mut homes = self.active_writer_home_ids();
        homes.retain(|home| !self.home_closed(home));
        homes
    }

    pub fn active_writer_home_ids(&self) -> BTreeSet<String> {
        self.homes()
            .filter(|home| self.writer_epoch_for(home).is_some())
            .map(str::to_owned)
            .collect()
    }

    pub fn writer_epoch_for(&self, fs_uuid: &str) -> Option<&str> {
        self.local
            .opened
            .get(fs_uuid)
            .map(String::as_str)
            .or_else(|| self.recorded_epoch(fs_uuid))
            .filter(|epoch| !self.local.verified.contains(*epoch))
    }

    /// The epoch on the disks themselves.
    pub(super) fn recorded_epoch(&self, fs_uuid: &str) -> Option<&str> {
        if let Some(epoch) = self.active_writer_homes.get(fs_uuid) {
            return Some(epoch.as_str());
        }
        self.writers_active
            .as_ref()
            .and_then(|(epoch, area)| (area == fs_uuid).then_some(epoch.as_str()))
    }

    pub fn set_writer_home(&mut self, fs_uuid: String, epoch: String) {
        self.local.opened.remove(&fs_uuid);
        self.active_writer_homes
            .insert(fs_uuid.clone(), epoch.clone());
        if self
            .writers_active
            .as_ref()
            .is_none_or(|(_, area)| *area == fs_uuid)
        {
            self.writers_active = Some((epoch, fs_uuid));
        }
    }

    pub fn clear_writer_home(&mut self, fs_uuid: &str) {
        self.local.opened.remove(fs_uuid);
        self.active_writer_homes.remove(fs_uuid);
        if self
            .writers_active
            .as_ref()
            .is_some_and(|(_, area)| area == fs_uuid)
        {
            self.writers_active = self
                .active_writer_homes
                .iter()
                .next()
                .map(|(area, epoch)| (epoch.clone(), area.clone()));
        }
    }

    /// Put the epochs this server kept into the records.
    pub(super) fn settle_writers(&mut self) {
        let homes: Vec<String> = self.homes().map(str::to_owned).collect();
        for home in homes {
            match self.writer_epoch_for(&home).map(str::to_owned) {
                Some(epoch) if self.recorded_epoch(&home) != Some(&epoch) => {
                    self.set_writer_home(home, epoch)
                }
                Some(_) => {}
                None => self.clear_writer_home(&home),
            }
        }
        self.local.opened.clear();
    }

    pub(super) fn validate(&self, installation: &str) -> Result<()> {
        require(
            self.writers_active
                .as_ref()
                .is_none_or(|(id, area)| valid_id(id) && guid(area) && self.has_home_fs_uuid(area)),
            "invalid active writer epoch",
        )?;
        require(
            self.active_writer_homes
                .iter()
                .all(|(area, id)| valid_id(id) && guid(area) && self.has_home_fs_uuid(area)),
            "invalid active writer home epoch",
        )?;
        self.validate_geometry(installation)?;
        let mut uuids = BTreeSet::new();
        for area in &self.areas {
            let mut ids = BTreeSet::new();
            require(
                area.devices.len() == area.legs.len()
                    && area.legs.iter().all(|leg| {
                        area.devices.get(leg).is_some_and(|d| {
                            d.devid > 0
                                && ids.insert(d.devid)
                                && guid(&d.uuid)
                                && uuids.insert(&d.uuid)
                                && d.bytes >= 256 << 20
                                && d.bytes % super::placement::EXTENT == 0
                        })
                    }),
                "missing or duplicate leg binding",
            )?;
        }
        Ok(())
    }
    pub(super) fn validate_geometry(&self, installation: &str) -> Result<()> {
        require(
            valid_name(&self.name) && !self.members.is_empty() && self.members.len() <= 32,
            "invalid pool name or membership",
        )?;
        require(
            self.folders.len() <= 1024 && self.retired.len() <= 4096,
            "record count limit exceeded",
        )?;
        let mut ids = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut parts = BTreeSet::new();
        let mut lvm = BTreeSet::new();
        for m in self.members.iter().chain(&self.retired) {
            m.validate()?;
            require(
                m.luks.is_some() == self.members[0].luks.is_some(),
                "mixed encrypted and plaintext members",
            )?;
            if let Some(c) = &m.luks {
                require(parts.insert(&c.uuid), "duplicate LUKS UUID")?;
            }
            require(
                parts.insert(&m.records_guid)
                    && parts.insert(&m.data_guid)
                    && lvm.insert(&m.pv_uuid)
                    && lvm.insert(&m.vg_uuid),
                "duplicate partition or LVM identity",
            )?;
        }
        for m in &self.members {
            require(
                ids.insert(&m.disk.id) && paths.insert(&m.disk.by_id),
                "duplicate disk",
            )?;
        }
        let active_set: BTreeSet<String> = self
            .members
            .iter()
            .map(|m| m.records_guid.clone())
            .collect();
        let retired_set: BTreeSet<String> = self
            .retired
            .iter()
            .map(|m| m.records_guid.clone())
            .collect();
        let mut areas = BTreeSet::new();
        let mut presets = BTreeSet::new();
        for a in &self.areas {
            let mut legs = BTreeSet::new();
            require(
                guid(&a.fs_uuid)
                    && areas.insert(&a.fs_uuid)
                    // Shared mirrors may cover different tiers of the same pool.
                    && (a.exclusive_folder.is_some() || a.preset != SmartPreset::Fast || presets.insert(a.preset)),
                "invalid or duplicate area",
            )?;
            let min = match a.preset {
                SmartPreset::SuperSafe => 3,
                SmartPreset::Safe => 2,
                SmartPreset::Fast => 1,
            };
            require(
                a.legs.len() >= min
                    && a.legs.len() <= 32
                    && a.legs.iter().all(|leg| {
                        legs.insert(leg) && (active_set.contains(leg) || retired_set.contains(leg))
                    }),
                "invalid area legs",
            )?;
            // Initial provisioning persists its geometry before mkfs has
            // assigned the device IDs. Published records require all bindings.
            if a.striped() && a.devices.is_empty() {
                require(
                    a.striped == Some(StripedSafe::new())
                        && a.preset == SmartPreset::Safe
                        && (4..=5).contains(&a.legs.len())
                        && a.exclusive_folder.is_none(),
                    "invalid initial striped area",
                )?;
            } else {
                a.validate_striped()?;
            }
            if let Some(pol) = &a.policy {
                require(
                    super::policy::validate_policy(
                        pol,
                        &active_set,
                        &retired_set,
                        super::policy::ValidationMode::LoadOrRecovery,
                    )
                    .is_ok(),
                    "invalid area layout policy",
                )?;
                if let super::policy::DiskScope::Exact { members } = &pol.scope {
                    let leg_set: BTreeSet<&String> = a.legs.iter().collect();
                    let pin_set: BTreeSet<&String> = members.iter().collect();
                    require(
                        leg_set == pin_set,
                        "area Exact policy members must match area legs",
                    )?;
                }
            }
            if let Some(fid) = &a.exclusive_folder {
                // Check all folders on the area (live and retained siblings).
                let all_on_area: Vec<&Folder> = self
                    .folders
                    .iter()
                    .filter(|f| f.area == a.fs_uuid)
                    .collect();
                require(
                    valid_id(fid)
                        && all_on_area.len() <= 1
                        && all_on_area.iter().all(|f| f.id == *fid),
                    "dedicated area has conflicting or sibling folders (including retained)",
                )?;
            }
        }
        let mut parity_homes = BTreeSet::new();
        let mut parity_mds = BTreeSet::new();
        let mut parity_lv_uuids = BTreeSet::new();
        let mut parity_dm_uuids = BTreeSet::new();
        for ps in &self.parity_sets {
            require(
                super::policy::valid_home_id(&ps.home_id)
                    && parity_homes.insert(&ps.home_id)
                    && !ps.md_uuid.is_empty()
                    && parity_mds.insert(&ps.md_uuid)
                    && guid(&ps.fs_uuid)
                    && areas.insert(&ps.fs_uuid)
                    && ps.data_offset_sectors > 0
                    && ps.chunk_bytes == super::parity::RAID5_CHUNK_BYTES
                    && ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES)
                        .contains(&ps.member_bytes)
                    && ps.member_bytes.is_multiple_of(super::placement::EXTENT)
                    && (3..=6).contains(&ps.members.len())
                    && ps.ready.as_ref().is_none_or(|ready| ready.valid(ps))
                    && ps.marks.as_ref().is_none_or(super::checksums::Marks::valid),
                "invalid parity set geometry",
            )?;
            require(
                matches!(ps.policy.recipe, super::policy::Recipe::Parity { p: 1 | 2 })
                    && ps.members.len() >= ps.policy.min_legs()
                    && super::policy::validate_policy(
                        &ps.policy,
                        &active_set,
                        &retired_set,
                        super::policy::ValidationMode::LoadOrRecovery,
                    )
                    .is_ok(),
                "invalid parity set policy",
            )?;
            let mut seen_pm = BTreeSet::new();
            for pm in &ps.members {
                require(
                    guid(&pm.member_guid)
                        && seen_pm.insert(&pm.member_guid)
                        && (active_set.contains(&pm.member_guid)
                            || retired_set.contains(&pm.member_guid))
                        && !pm.lv_uuid.is_empty()
                        && parity_lv_uuids.insert(&pm.lv_uuid)
                        && !pm.dm_uuid.is_empty()
                        && parity_dm_uuids.insert(&pm.dm_uuid)
                        && pm.provided_data_sectors > 0
                        && pm.sector_size == 4096
                        && pm.tag_size == 4
                        && matches!(
                            pm.journal_size,
                            super::parity::COMPACT_JOURNAL_BYTES
                                | super::parity::DEFAULT_JOURNAL_BYTES
                        )
                        && (ps.state != ParitySetState::Ready || pm.verified),
                    "invalid parity member proof or geometry",
                )?;
            }
            if let super::policy::DiskScope::Exact { members } = &ps.policy.scope {
                let pin_set: BTreeSet<&String> = members.iter().collect();
                require(
                    seen_pm == pin_set,
                    "parity set Exact policy members must match parity members",
                )?;
            }
            if !ps.extra_tiers.is_empty() {
                require(
                    ps.supports_spanning(),
                    "spanning extra tiers is supported only for single-parity (p=1) sets",
                )?;
                let mut seen_tier_indices = BTreeSet::new();
                let mut seen_devids = BTreeSet::from([1u64]);
                for tier in &ps.extra_tiers {
                    let valid_kind = match tier.kind {
                        TierKind::Raid5Ppl => {
                            (3..=6).contains(&tier.members.len())
                                && tier.chunk_bytes == super::parity::RAID5_CHUNK_BYTES
                        }
                        TierKind::Raid1Mirror => tier.members.len() == 2 && tier.chunk_bytes == 0,
                    };
                    require(
                        tier.tier_index >= 1
                            && seen_tier_indices.insert(tier.tier_index)
                            && tier.devid >= 2
                            && seen_devids.insert(tier.devid)
                            && !tier.md_uuid.is_empty()
                            && parity_mds.insert(&tier.md_uuid)
                            && tier.data_offset_sectors > 0
                            && ((256 << 20)..=super::preview::MAX_PARITY_MEMBER_BYTES)
                                .contains(&tier.member_bytes)
                            && tier.member_bytes.is_multiple_of(super::placement::EXTENT)
                            && valid_kind,
                        "invalid spanned parity tier geometry",
                    )?;
                    let mut seen_tier_pm = BTreeSet::new();
                    for pm in &tier.members {
                        require(
                            guid(&pm.member_guid)
                                && seen_tier_pm.insert(&pm.member_guid)
                                && (active_set.contains(&pm.member_guid)
                                    || retired_set.contains(&pm.member_guid))
                                && !pm.lv_uuid.is_empty()
                                && parity_lv_uuids.insert(&pm.lv_uuid)
                                && !pm.dm_uuid.is_empty()
                                && parity_dm_uuids.insert(&pm.dm_uuid)
                                && pm.provided_data_sectors > 0
                                && pm.sector_size == 4096
                                && pm.tag_size == 4
                                && matches!(
                                    pm.journal_size,
                                    super::parity::COMPACT_JOURNAL_BYTES
                                        | super::parity::DEFAULT_JOURNAL_BYTES
                                )
                                && (tier.state != ParitySetState::Ready || pm.verified),
                            "invalid spanned parity tier member proof or geometry",
                        )?;
                    }
                }
            }
        }
        let mut fm_homes = BTreeSet::new();
        for fm in &self.fast_mirrors {
            require(
                super::policy::valid_home_id(&fm.home_id)
                    && fm_homes.insert(&fm.home_id)
                    && !fm.md_uuid.is_empty()
                    && parity_mds.insert(&fm.md_uuid)
                    && guid(&fm.fs_uuid)
                    && areas.insert(&fm.fs_uuid)
                    && fm.exported_sectors > 0
                    && fm.saves_on.as_ref().is_none_or(|on| on.valid())
                    && fm.first_pass.as_ref().is_none_or(|pass| pass.valid())
                    && fm.marks.as_ref().is_none_or(super::checksums::Marks::valid)
                    && !fm.ssd_side.is_empty()
                    && !fm.hdd_side.is_empty()
                    && fm.ssd_side.is_disjoint(&fm.hdd_side)
                    && fm
                        .ssd_side
                        .iter()
                        .chain(fm.hdd_side.iter())
                        .all(|g| guid(g) && (active_set.contains(g) || retired_set.contains(g))),
                "invalid FastMirror geometry",
            )?;
        }
        let mut cache_homes = BTreeSet::new();
        for ca in &self.cache_attachments {
            require(
                super::policy::valid_home_id(&ca.home_id)
                    && cache_homes.insert(&ca.home_id)
                    && !ca.origin_uuid.is_empty()
                    && ca.origin_sectors > 0
                    && ca.metadata_version == 2
                    && (1..=2).contains(&ca.cache_members.len())
                    && ca
                        .cache_members
                        .iter()
                        .all(|g| guid(g) && (active_set.contains(g) || retired_set.contains(g))),
                "invalid SSD cache attachment geometry",
            )?;
        }
        super::policy::check_record_budget(self, false)?;
        let mut names = BTreeSet::new();
        let mut folders = BTreeSet::new();
        let mut sub_ids = BTreeSet::new();
        let mut subvols = BTreeSet::new();
        let mut history = BTreeSet::new();
        for f in &self.folders {
            require(f.snapshots.len() <= 256, "snapshot limit exceeded")?;
            for snap in &f.snapshots {
                require(
                    valid_id(&snap.id)
                        && history.insert(&snap.id)
                        && snap.subvolume_id >= 256
                        && subvols.insert((&f.area, snap.subvolume_id))
                        && guid(&snap.subvolume_uuid)
                        && sub_ids.insert(&snap.subvolume_uuid)
                        && snap.created > 0
                        && snap.automatic.iter().all(|name| {
                            crate::storage::snapshots::Kind::ALL
                                .iter()
                                .any(|k| k.name() == name)
                        }),
                    "invalid snapshot binding",
                )?;
            }
            require(
                valid_id(&f.id)
                    && folders.insert(&f.id)
                    && f.retained_from.as_ref().is_none_or(|id| {
                        valid_id(id)
                            && *id != f.id
                            && f.retained_until.is_some()
                            && f.grants.is_empty()
                    })
                    && valid_name(&f.name)
                    && (f.retained_until.is_some() || names.insert(f.name.to_lowercase()))
                    && guid(&f.subvolume_uuid)
                    && sub_ids.insert(&f.subvolume_uuid)
                    && areas.contains(&f.area)
                    && f.subvolume_id >= 256
                    && subvols.insert((&f.area, f.subvolume_id)),
                "invalid folder",
            )?;
            let mut accounts = BTreeSet::new();
            for g in &f.grants {
                require(
                    valid_id(&g.account_uid)
                        && valid_name(&g.name_at_grant)
                        && g.installation_id == installation
                        && (1..=MAX_EPOCH).contains(&g.epoch)
                        && accounts.insert(&g.account_uid),
                    "invalid or duplicate grant",
                )?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub pool: String,
    pub installation: String,
    pub generation: u64,
    pub writer_epoch: u64,
    pub grant_epoch: u64,
    pub txid: String,
    pub parent: Option<String>,
    pub digest: String,
    pub min_reader: u32,
    pub min_writer: u32,
}

impl Revision {
    pub(super) fn validate(&self) -> Result<()> {
        if self.min_reader > VERSION {
            return Err(newer());
        }
        require(
            valid_id(&self.pool)
                && valid_id(&self.installation)
                && valid_id(&self.txid)
                && hash(&self.digest)
                && (1..=MAX_EPOCH).contains(&self.generation)
                && self.grant_epoch <= MAX_EPOCH
                && self.writer_epoch == self.generation
                && match &self.parent {
                    None => self.generation == 1,
                    Some(p) => self.generation > 1 && hash(p),
                },
            "invalid revision",
        )?;
        require(
            self.min_reader == VERSION && self.min_writer == VERSION,
            "unsupported records version",
        )
    }
}
