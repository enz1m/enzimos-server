//! Single serialized host-wide admission ledger across all Smart pools.
//!
//! Tracks both dm-integrity parity slices (open, promised, initializing,
//! replacement, and reserved recovery/overlay mappings) and dedicated per-folder
//! btrfs homes against the 300 MiB host-wide RAM envelope (plan §19.3, B-07).

use super::{Result, Store, require};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Total host-wide dm-integrity mapping ceiling at J=8 MiB (M0a P-16, B-07).
pub const MAX_INTEGRITY_MAPPINGS_8M: usize = 20;

/// Total host-wide dm-integrity mapping ceiling at J=4 MiB (B-07: 24 + 4 overlays = 252 MiB peak).
pub const MAX_INTEGRITY_MAPPINGS_4M: usize = 24;

/// Worst-case recovery/overlay mappings reserved inside the ceiling before
/// selling steady-state parity slices (B-07: 4 overlays for a 4-wide set).
pub const RECOVERY_MAPPING_RESERVE: usize = 4;

/// Conservative initial cap on dedicated per-folder btrfs homes per server.
pub const MAX_DEDICATED_HOMES: usize = 16;

/// Host-wide storage memory budget in MiB (plan §19.3, with 15% safety margin).
pub const HOST_RAM_BUDGET_MIB: u64 = 300;

/// Measured per-mapping steady/peak RAM estimates from B-07 (MiB).
pub const RAM_PER_8M_MAPPING_MIB: u64 = 13;
pub const RAM_PER_4M_MAPPING_MIB: u64 = 9;
/// Conservative per-dedicated-btrfs-home memory charge (MiB, incl. mount/cache/workers).
pub const RAM_PER_DEDICATED_HOME_MIB: u64 = 4;

const LEDGER_PATH: &str = "admission-ledger";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum MappingRole {
    Open,
    Promised,
    Initialising,
    Replacement,
    TemporaryRecovery,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MappingEntry {
    pub pool: String,
    pub home_id: String,
    pub role: MappingRole,
    pub journal_mib: u32,
    pub count: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DedicatedHomeEntry {
    pub pool: String,
    pub home_id: String,
    pub folder_id: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdmissionLedger {
    /// Keyed by unique reservation ID (e.g. "{pool}:{home_id}:{role}").
    pub mappings: BTreeMap<String, MappingEntry>,
    /// Keyed by durable home_id.
    pub dedicated_homes: BTreeMap<String, DedicatedHomeEntry>,
    /// Pools whose obligations were accounted for in this ledger snapshot (Blocker D).
    #[serde(default)]
    pub known_pools: std::collections::BTreeSet<String>,
    /// Default journal size in MiB (8 by default; 4 qualified in B-07 for higher counts).
    #[serde(default = "default_journal_mib")]
    pub default_journal_mib: u32,
}

/// Result of per-pool boot admission reconstruction (Blocker D).
/// Healthy pools are admitted into `ledger`; bad/over-cap/uncovered pools are
/// quarantined individually without taking unrelated healthy pools offline.
#[derive(Clone, Debug)]
pub struct LedgerReconstruction {
    pub ledger: AdmissionLedger,
    pub quarantined_pools: BTreeMap<String, String>,
}

fn default_journal_mib() -> u32 {
    8
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HostBudget {
    pub default_journal_mib: u32,
    pub max_total_slices: usize,
    pub reserved_for_recovery: usize,
    pub sellable_slices: usize,
    pub slices_in_use: usize,
    pub slices_preparing: usize,
    pub slices_available: usize,
    pub dedicated_homes_used: usize,
    pub dedicated_homes_max: usize,
    pub estimated_ram_mib: u64,
    pub ram_budget_mib: u64,
}

impl AdmissionLedger {
    pub fn max_total_mappings(&self) -> usize {
        if self.default_journal_mib <= 4 {
            MAX_INTEGRITY_MAPPINGS_4M
        } else {
            MAX_INTEGRITY_MAPPINGS_8M
        }
    }

    pub fn steady_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| m.role != MappingRole::TemporaryRecovery)
            .map(|m| m.count)
            .sum()
    }

    pub fn preparing_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| {
                matches!(
                    m.role,
                    MappingRole::Promised | MappingRole::Initialising | MappingRole::Replacement
                )
            })
            .map(|m| m.count)
            .sum()
    }

    pub fn open_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| m.role == MappingRole::Open)
            .map(|m| m.count)
            .sum()
    }

    pub fn temporary_mappings(&self) -> usize {
        self.mappings
            .values()
            .filter(|m| m.role == MappingRole::TemporaryRecovery)
            .map(|m| m.count)
            .sum()
    }

    /// Projected peak RAM in MiB including worst-case recovery overlap and 15% safety margin.
    pub fn projected_ram_mib(&self, extra_slices: usize, extra_journal_mib: u32, extra_homes: usize) -> u64 {
        let mut base: u64 = 0;
        for m in self.mappings.values() {
            let per = if m.journal_mib <= 4 {
                RAM_PER_4M_MAPPING_MIB
            } else {
                RAM_PER_8M_MAPPING_MIB
            };
            base = base.saturating_add(per * m.count as u64);
        }
        let extra_per = if extra_journal_mib <= 4 {
            RAM_PER_4M_MAPPING_MIB
        } else {
            RAM_PER_8M_MAPPING_MIB
        };
        base = base.saturating_add(extra_per * extra_slices as u64);
        // Always include the reserved recovery overlay slots if not already active.
        let active_recovery = self.temporary_mappings();
        let unallocated_recovery = RECOVERY_MAPPING_RESERVE.saturating_sub(active_recovery);
        let rec_per = if self.default_journal_mib <= 4 {
            RAM_PER_4M_MAPPING_MIB
        } else {
            RAM_PER_8M_MAPPING_MIB
        };
        base = base.saturating_add(rec_per * unallocated_recovery as u64);
        let homes = self.dedicated_homes.len() + extra_homes;
        base = base.saturating_add(RAM_PER_DEDICATED_HOME_MIB * homes as u64);
        // Apply 15% variance margin (plan §19.3): ceil(base * 115 / 100).
        base.saturating_mul(115).div_ceil(100)
    }

    pub fn budget(&self) -> HostBudget {
        let max_total = self.max_total_mappings();
        let sellable = max_total.saturating_sub(RECOVERY_MAPPING_RESERVE);
        let steady = self.steady_mappings();
        HostBudget {
            default_journal_mib: self.default_journal_mib,
            max_total_slices: max_total,
            reserved_for_recovery: RECOVERY_MAPPING_RESERVE,
            sellable_slices: sellable,
            slices_in_use: self.open_mappings(),
            slices_preparing: self.preparing_mappings(),
            slices_available: sellable.saturating_sub(steady),
            dedicated_homes_used: self.dedicated_homes.len(),
            dedicated_homes_max: MAX_DEDICATED_HOMES,
            estimated_ram_mib: self.projected_ram_mib(0, self.default_journal_mib, 0),
            ram_budget_mib: HOST_RAM_BUDGET_MIB,
        }
    }

    /// Admit steady-state or recovery parity slices (always preserving RECOVERY_MAPPING_RESERVE
    /// for steady-state requests and enforcing the 300 MiB RAM budget on every role).
    pub fn admit_slices(
        &mut self,
        key: String,
        entry: MappingEntry,
    ) -> Result<()> {
        require(entry.count > 0, "empty slice reservation")?;
        require(
            entry.journal_mib == 4 || entry.journal_mib == 8,
            "unsupported integrity journal size (only 4 MiB and 8 MiB are qualified)",
        )?;
        require(!self.mappings.contains_key(&key), "duplicate slice reservation")?;
        if entry.role == MappingRole::TemporaryRecovery {
            let total = self.steady_mappings() + self.temporary_mappings() + entry.count;
            require(
                total <= self.max_total_mappings(),
                "host recovery mapping ceiling reached",
            )?;
        } else {
            let sellable = self
                .max_total_mappings()
                .saturating_sub(RECOVERY_MAPPING_RESERVE);
            let next_steady = self.steady_mappings() + entry.count;
            require(
                next_steady <= sellable,
                &format!(
                    "this server supports up to {sellable} protected parity slices ({} already in use or preparing)",
                    self.steady_mappings()
                ),
            )?;
        }
        let mut trial = self.clone();
        trial.mappings.insert(key.clone(), entry.clone());
        let ram = trial.projected_ram_mib(0, trial.default_journal_mib, 0);
        require(
            ram <= HOST_RAM_BUDGET_MIB,
            &format!(
                "host storage memory budget exceeded ({ram} MiB projected > {HOST_RAM_BUDGET_MIB} MiB cap)"
            ),
        )?;
        self.mappings.insert(key, entry);
        Ok(())
    }

    pub fn release_slices(&mut self, key: &str) -> bool {
        self.mappings.remove(key).is_some()
    }

    /// Admit a dedicated per-folder btrfs home against both the count cap and RAM envelope.
    pub fn admit_dedicated_home(&mut self, entry: DedicatedHomeEntry) -> Result<()> {
        if self.dedicated_homes.contains_key(&entry.home_id) {
            return Ok(());
        }
        require(
            self.dedicated_homes.len() < MAX_DEDICATED_HOMES,
            &format!(
                "this server supports up to {MAX_DEDICATED_HOMES} dedicated folder layouts ({MAX_DEDICATED_HOMES} in use)"
            ),
        )?;
        let ram = self.projected_ram_mib(0, self.default_journal_mib, 1);
        require(
            ram <= HOST_RAM_BUDGET_MIB,
            &format!(
                "host storage memory budget exceeded ({ram} MiB projected > {HOST_RAM_BUDGET_MIB} MiB cap)"
            ),
        )?;
        self.dedicated_homes.insert(entry.home_id.clone(), entry);
        Ok(())
    }

    pub fn release_dedicated_home(&mut self, home_id: &str) -> bool {
        self.dedicated_homes.remove(home_id).is_some()
    }

    /// Admit all parity sets and dedicated homes of a pool layout (e.g. on import, Blocker D).
    pub fn admit_pool_layout(&mut self, pool: &str, layout: &super::Layout) -> Result<()> {
        let mut trial = self.clone();
        for set in &layout.parity_sets {
            let role = match set.state {
                super::records::ParitySetState::Initialising => MappingRole::Initialising,
                _ => MappingRole::Open,
            };
            let j_mib = set
                .members
                .first()
                .map(|m| (m.journal_size >> 20) as u32)
                .unwrap_or(trial.default_journal_mib);
            let key = format!("{pool}:{}:steady", set.home_id);
            trial.admit_slices(
                key,
                MappingEntry {
                    pool: pool.to_owned(),
                    home_id: set.home_id.clone(),
                    role,
                    journal_mib: j_mib,
                    count: set.members.len(),
                },
            )?;
        }
        for area in &layout.areas {
            if let Some(fid) = &area.exclusive_folder {
                trial.admit_dedicated_home(DedicatedHomeEntry {
                    pool: pool.to_owned(),
                    home_id: area.fs_uuid.clone(),
                    folder_id: fid.clone(),
                })?;
            }
        }
        trial.known_pools.insert(pool.to_owned());
        *self = trial;
        Ok(())
    }
}

impl Store {
    pub fn admission_ledger(&self) -> Result<AdmissionLedger> {
        if !self.journal.exists(LEDGER_PATH)? {
            return Ok(AdmissionLedger {
                default_journal_mib: default_journal_mib(),
                ..Default::default()
            });
        }
        self.journal.single(LEDGER_PATH)
    }

    pub fn save_admission_ledger(&mut self, ledger: &AdmissionLedger) -> Result<()> {
        require(
            ledger.default_journal_mib == 4 || ledger.default_journal_mib == 8,
            "unsupported journal size",
        )?;
        self.journal.replace(LEDGER_PATH, ledger)?;
        super::store::cache_ledger(ledger);
        Ok(())
    }

    pub fn host_budget(&self) -> Result<HostBudget> {
        Ok(self.admission_ledger()?.budget())
    }

    /// Reconstruct the host-wide admission ledger PER POOL on boot (Blocker D).
    /// Healthy pools with verified layouts or covered prior obligations are admitted;
    /// any single corrupt, over-cap, or uncovered offline pool is quarantined individually
    /// so unrelated healthy pools remain available after a clean reboot.
    pub fn reconstruct_ledger(&mut self) -> Result<LedgerReconstruction> {
        let (had_prior, prev) = if self.journal.exists(LEDGER_PATH)? {
            match self.journal.single::<AdmissionLedger>(LEDGER_PATH) {
                Ok(l) => (true, l),
                Err(e) => {
                    tracing::warn!(%e, "prior admission ledger unreadable; rebuilding from verified pool records");
                    (
                        false,
                        AdmissionLedger {
                            default_journal_mib: default_journal_mib(),
                            ..Default::default()
                        },
                    )
                }
            }
        } else {
            (
                false,
                AdmissionLedger {
                    default_journal_mib: default_journal_mib(),
                    ..Default::default()
                },
            )
        };
        let prev_journal = prev.default_journal_mib;
        let mut ledger = AdmissionLedger {
            default_journal_mib: prev_journal,
            ..Default::default()
        };
        let mut quarantined_pools = BTreeMap::new();

        for pool in self.enrolled_pools()? {
            let mut trial = ledger.clone();
            let pool_res: Result<()> = (|| {
                let h = self.history(&pool)?;
                if h.destroyed && self.pending_job(&pool)?.is_none() {
                    return Ok(());
                }
                let create_job_path = format!("pools/{pool}/parity-create-job");
                let mut charged_jobs: BTreeMap<String, usize> = BTreeMap::new();
                if self.journal.exists(&create_job_path)?
                    && let Some(job) = self
                        .journal
                        .single::<Option<super::parity::ParityCreateJob>>(&create_job_path)?
                {
                    let key = format!("{pool}:{}:steady", job.home_id);
                    require(
                        job.journal_mib == 4 || job.journal_mib == 8,
                        "corrupt parity-create-job journal size",
                    )?;
                    trial.admit_slices(
                        key,
                        MappingEntry {
                            pool: pool.clone(),
                            home_id: job.home_id.clone(),
                            role: MappingRole::Initialising,
                            journal_mib: job.journal_mib,
                            count: job.members.len(),
                        },
                    )?;
                    charged_jobs.insert(job.home_id, job.members.len());
                }
                match self.verified_layout(&pool) {
                    Ok(layout) => {
                        for set in &layout.parity_sets {
                            if charged_jobs.get(&set.home_id) == Some(&set.members.len()) {
                                continue;
                            }
                            let role = match set.state {
                                super::records::ParitySetState::Initialising => {
                                    MappingRole::Initialising
                                }
                                _ => MappingRole::Open,
                            };
                            let j_mib = set
                                .members
                                .first()
                                .map(|m| (m.journal_size >> 20) as u32)
                                .unwrap_or(prev_journal);
                            let key = format!("{pool}:{}:steady", set.home_id);
                            trial.admit_slices(
                                key,
                                MappingEntry {
                                    pool: pool.clone(),
                                    home_id: set.home_id.clone(),
                                    role,
                                    journal_mib: j_mib,
                                    count: set.members.len(),
                                },
                            )?;
                        }
                        for area in &layout.areas {
                            if let Some(fid) = &area.exclusive_folder {
                                trial.admit_dedicated_home(DedicatedHomeEntry {
                                    pool: pool.clone(),
                                    home_id: area.fs_uuid.clone(),
                                    folder_id: fid.clone(),
                                })?;
                            }
                        }
                        trial.known_pools.insert(pool.clone());
                    }
                    Err(_) => {
                        if h.head.is_none() {
                            return Ok(());
                        }
                        // Offline/unsettled pool with a committed head: require explicit prior
                        // coverage for THIS pool (an empty prior file does not suffice).
                        require(
                            had_prior && prev.known_pools.contains(&pool),
                            &format!(
                                "pool {pool} is offline/unsettled with no verified prior admission coverage"
                            ),
                        )?;
                        for (k, v) in &prev.mappings {
                            if v.pool == pool && !trial.mappings.contains_key(k) {
                                trial.admit_slices(k.clone(), v.clone())?;
                            }
                        }
                        for v in prev.dedicated_homes.values() {
                            if v.pool == pool {
                                trial.admit_dedicated_home(v.clone())?;
                            }
                        }
                        trial.known_pools.insert(pool.clone());
                    }
                }
                Ok(())
            })();

            match pool_res {
                Ok(()) => ledger = trial,
                Err(e) => {
                    tracing::error!(%pool, %e, "quarantining pool during boot admission reconstruction");
                    quarantined_pools.insert(pool, e.to_string());
                }
            }
        }
        // Preserve any active TemporaryRecovery overlay reservations for non-quarantined pools.
        for (k, v) in &prev.mappings {
            if v.role == MappingRole::TemporaryRecovery
                && !quarantined_pools.contains_key(&v.pool)
                && !ledger.mappings.contains_key(k)
            {
                let _ = ledger.admit_slices(k.clone(), v.clone());
            }
        }
        self.save_admission_ledger(&ledger)?;
        Ok(LedgerReconstruction {
            ledger,
            quarantined_pools,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_reserves_recovery_slots_and_enforces_ram_and_home_caps() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        // At J=8 MiB: max=20, recovery_reserve=4 -> sellable=16.
        assert_eq!(ledger.budget().sellable_slices, 16);

        // Two pools competing for slices: pool A takes 12 (three 4-wide sets), pool B takes 4.
        for i in 0..3 {
            ledger
                .admit_slices(
                    format!("poolA:set{i}"),
                    MappingEntry {
                        pool: "poolA".into(),
                        home_id: format!("set{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: 4,
                    },
                )
                .unwrap();
        }
        // Pool B tries to take 4 -> hits 16 slices; projected RAM = (16+4)*13*1.15 = 299 MiB <= 300 MiB!
        ledger
            .admit_slices(
                "poolB:set0".into(),
                MappingEntry {
                    pool: "poolB".into(),
                    home_id: "set0".into(),
                    role: MappingRole::Promised,
                    journal_mib: 8,
                    count: 4,
                },
            )
            .unwrap();
        assert_eq!(ledger.budget().slices_available, 0);

        // Another steady slice must be refused so recovery slots stay available.
        assert!(
            ledger
                .admit_slices(
                    "poolB:set1".into(),
                    MappingEntry {
                        pool: "poolB".into(),
                        home_id: "set1".into(),
                        role: MappingRole::Promised,
                        journal_mib: 8,
                        count: 3,
                    },
                )
                .is_err()
        );

        // Temporary recovery overlays (4) STILL succeed at saturation!
        ledger
            .admit_slices(
                "poolA:rec0".into(),
                MappingEntry {
                    pool: "poolA".into(),
                    home_id: "set0".into(),
                    role: MappingRole::TemporaryRecovery,
                    journal_mib: 8,
                    count: 4,
                },
            )
            .unwrap();

        // Dedicated home cap is enforced independently.
        let mut homes = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        for i in 0..MAX_DEDICATED_HOMES {
            homes
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "poolA".into(),
                    home_id: format!("h{i}"),
                    folder_id: format!("f{i}"),
                })
                .unwrap();
        }
        assert!(
            homes
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "poolA".into(),
                    home_id: "overflow".into(),
                    folder_id: "foverflow".into(),
                })
                .is_err()
        );
    }

    #[test]
    fn four_mib_journal_allows_up_to_20_sellable_slices_within_300_mib() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 4,
            ..Default::default()
        };
        assert_eq!(ledger.budget().sellable_slices, 20);
        for i in 0..5 {
            ledger
                .admit_slices(
                    format!("pool:s{i}"),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 4,
                        count: 4,
                    },
                )
                .unwrap();
        }
        assert!(ledger.budget().estimated_ram_mib <= HOST_RAM_BUDGET_MIB);

        // Unsupported journal size (e.g. 64 MiB) must be rejected, never billed at 8 MiB rate.
        assert!(
            ledger
                .admit_slices(
                    "pool:badj".into(),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: "badj".into(),
                        role: MappingRole::TemporaryRecovery,
                        journal_mib: 64,
                        count: 1,
                    },
                )
                .is_err()
        );

        // TemporaryRecovery must also respect the 300 MiB RAM cap.
        let mut tight = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        for i in 0..3 {
            tight
                .admit_slices(
                    format!("pool:s{i}"),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: 4,
                    },
                )
                .unwrap();
        }
        // Adding 10 dedicated homes raises RAM close to the 300 MiB ceiling,
        // so admitting extra TemporaryRecovery slices beyond the reserve must be refused.
        for i in 0..8 {
            tight
                .admit_dedicated_home(DedicatedHomeEntry {
                    pool: "pool".into(),
                    home_id: format!("dh{i}"),
                    folder_id: format!("df{i}"),
                })
                .unwrap();
        }
        assert!(
            tight
                .admit_slices(
                    "pool:rec-over".into(),
                    MappingEntry {
                        pool: "pool".into(),
                        home_id: "rec-over".into(),
                        role: MappingRole::TemporaryRecovery,
                        journal_mib: 8,
                        count: 8,
                    },
                )
                .is_err()
        );
    }

    #[test]
    fn blocker_d_14_plus_3_import_is_refused_without_corrupting_existing_ledger() {
        let mut ledger = AdmissionLedger {
            default_journal_mib: 8,
            ..Default::default()
        };
        // Seed 14 steady 8 MiB slices (2x 4-wide + 2x 3-wide = 14 <= 16 sellable).
        for (i, cnt) in [(0, 4), (1, 4), (2, 3), (3, 3)] {
            ledger
                .admit_slices(
                    format!("healthy:s{i}:steady"),
                    MappingEntry {
                        pool: "healthy".into(),
                        home_id: format!("s{i}"),
                        role: MappingRole::Open,
                        journal_mib: 8,
                        count: cnt,
                    },
                )
                .unwrap();
        }
        ledger.known_pools.insert("healthy".into());
        assert_eq!(ledger.steady_mappings(), 14);

        // Attempt to import a 3-slice parity set (14 + 3 = 17 > 16 sellable) -> MUST be refused!
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let m3 = super::super::tests::member(3);
        let imported = super::super::Layout {
            writers_active: None,
            name: "imported".into(),
            members: vec![m1.clone(), m2.clone(), m3.clone()],
            retired: vec![],
            areas: vec![],
            parity_sets: vec![super::super::records::ParitySet {
                home_id: "0123456789abcdef0123456789abcdef".into(),
                md_uuid: "00000000:00000000:00000000:00000002".into(),
                fs_uuid: "00000000-0000-0000-0000-000000000088".into(),
                data_offset_sectors: 262_144,
                chunk_bytes: 128 << 10,
                member_bytes: 512 << 20,
                state: super::super::records::ParitySetState::Ready,
                policy: super::super::policy::LayoutPolicy {
                    recipe: super::super::policy::Recipe::Parity { p: 1 },
                    scope: super::super::policy::DiskScope::Exact {
                        members: std::collections::BTreeSet::from([
                            m1.records_guid.clone(),
                            m2.records_guid.clone(),
                            m3.records_guid.clone(),
                        ]),
                    },
                    media: super::super::policy::MediaFilter::Any,
                    cache: None,
                },
                members: [m1.records_guid, m2.records_guid, m3.records_guid]
                    .into_iter()
                    .enumerate()
                    .map(|(idx, g)| super::super::records::ParityMember {
                        member_guid: g,
                        lv_uuid: format!("lv-{idx}"),
                        dm_uuid: format!("dm-{idx}"),
                        provided_data_sectors: 1000,
                        sector_size: 4096,
                        tag_size: 4,
                        journal_size: 8 << 20,
                        verified: true,
                    })
                    .collect(),
            }],
            folders: vec![],
        };
        assert!(ledger.admit_pool_layout("imported", &imported).is_err());
        // Existing healthy pool accounting must remain untouched.
        assert_eq!(ledger.steady_mappings(), 14);
        assert!(ledger.known_pools.contains("healthy"));
        assert!(!ledger.known_pools.contains("imported"));
    }
}
