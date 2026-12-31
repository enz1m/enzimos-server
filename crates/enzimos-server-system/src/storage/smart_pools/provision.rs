//! Fresh disks only. A durable provisioning record precedes erase. The
//! approved erase helper is deliberately single-shot. Recovery never
//! infers permission to re-erase a disk from a missing PV or signature.
use super::linux::{DEVICES, command, lvm, lvm_on, pv};
use super::placement::{self, EXTENT, Space};
use super::{Area, Layout, Member, RecordDisk, Result, Revision, Store, invalid, nonce, require};
use crate::operation::plan_digest;
use crate::storage::{erase, inventory, pools, state::StateFiles, valid_name};
use enzimos_server_protocol::{SmartOperation, SmartPreset};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    pub name: String,
    pub disks: Vec<String>,
    pub preset: SmartPreset,
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub encrypted: bool,
    #[serde(
        default,
        rename = "tpmAutoUnlock",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub tpm_auto_unlock: bool,
    #[serde(default, rename = "prepId", skip_serializing_if = "Option::is_none")]
    pub prep_id: Option<String>,
    #[serde(default, rename = "prepActor", skip_serializing_if = "Option::is_none")]
    pub prep_actor: Option<String>,
    #[serde(
        default,
        rename = "prepSession",
        skip_serializing_if = "Option::is_none"
    )]
    pub prep_session: Option<String>,
}

pub(super) fn striped_candidate(preset: SmartPreset, spaces: &[Space]) -> Result<bool> {
    Ok(preset == SmartPreset::Safe
        && placement::striped_fits(spaces)?
        && crate::update::striped_safe_ready())
}

fn check_creation(area: &Area, legs: &[placement::Leg]) -> Result<()> {
    if area.striped() {
        require(
            area.preset == SmartPreset::Safe
                && (4..=5).contains(&legs.len())
                && legs.iter().all(|l| l.extents == legs[0].extents)
                && area.striped == Some(super::records::StripedSafe::new())
                && crate::update::striped_safe_ready(),
            "Striped Safe needs update 17 or later in the restore point. Review the folder again.",
        )?;
    }
    Ok(())
}

pub(super) fn guid() -> Result<String> {
    let s = nonce()?;
    Ok(format!(
        "{}-{}-4{}-8{}-{}",
        &s[..8],
        &s[8..12],
        &s[13..16],
        &s[17..20],
        &s[20..]
    ))
}
fn lvm_id() -> Result<String> {
    let s = nonce()?;
    Ok(format!(
        "{}-{}-{}-{}-{}-{}-{}",
        &s[..6],
        &s[6..10],
        &s[10..14],
        &s[14..18],
        &s[18..22],
        &s[22..26],
        &s[26..]
    ))
}

fn member_overhead(m: &Member) -> u64 {
    (80 << 20) + m.luks.as_ref().map_or(0, |c| c.offset_bytes)
}

pub(super) fn blank_space(m: &Member) -> Space {
    // Allow room for GPT, both metadata areas and PE alignment.
    Space {
        member: m.records_guid.clone(),
        disk_bytes: m.disk.size_bytes,
        free_extents: m.disk.size_bytes.saturating_sub(member_overhead(m)) / EXTENT,
        reserved_extents: 0,
    }
}

impl Create {
    fn check_encryption(&self) -> Result<()> {
        let binding = [&self.prep_id, &self.prep_actor, &self.prep_session];
        if self.encrypted {
            require(
                binding
                    .iter()
                    .all(|x| x.as_ref().is_some_and(|s| !s.is_empty())),
                "prepare and confirm a recovery key first",
            )?;
            crate::storage::encryption::check_secret_environment()?;
            if self.tpm_auto_unlock {
                crate::storage::encryption::tpm_seal_preconditions()?;
            }
        } else {
            require(
                !self.tpm_auto_unlock && binding.iter().all(|x| x.is_none()),
                "encryption options require encrypted creation",
            )?;
        }
        Ok(())
    }
    pub fn plan(&self, store: &Store, state: &StateFiles) -> Result<Value> {
        self.check_encryption()?;
        require(
            valid_name(&self.name) && (1..=32).contains(&self.disks.len()),
            "invalid pool or disk count",
        )?;
        let durable = state.durable_checked()?;
        require(
            !durable.has_pool(&self.name)
                && !std::path::Path::new(crate::storage::POOL_ROOT)
                    .join(&self.name)
                    .try_exists()
                    .map_err(super::unavailable)?,
            "pool name in use",
        )?;
        let disks =
            pools::select_empty(&self.disks, &inventory::gather_with(&durable, Some(store))?)?;
        crate::vms::check_new_disks(state, self.disks.iter().map(String::as_str))?;
        let contents = erase::review(&disks)?;
        let mut members = Vec::new();
        for disk in disks {
            let m = Member {
                disk,
                records_guid: guid()?,
                data_guid: guid()?,
                luks: self
                    .encrypted
                    .then(super::crypto::Container::new)
                    .transpose()?,
                pv_uuid: lvm_id()?,
                vg_uuid: lvm_id()?,
            };
            m.validate()?;
            members.push(m);
        }
        let legs = placement::place(
            self.preset,
            &members.iter().map(blank_space).collect::<Vec<_>>(),
            self.bytes,
        )
        .map_err(|error| {
            let count = members.len();
            if count < placement::copies(self.preset) {
                return error;
            }
            let overhead = members.iter().map(member_overhead).max().unwrap_or_default();
            let minimum = placement::minimum_blank_disk(self.preset, count, self.bytes, overhead);
            if !members.iter().any(|m| m.disk.size_bytes < minimum) {
                return error;
            }
            invalid(format!(
                "The selected disks are too small for this pool. For this starting size, use disks of at least {} GB each.",
                minimum.div_ceil(1_000_000_000)
            ))
        })?;
        require(
            self.preset != SmartPreset::Safe || legs.len() == members.len(),
            "not enough space on all selected disks",
        )?;
        let striped = striped_candidate(
            self.preset,
            &members.iter().map(blank_space).collect::<Vec<_>>(),
        )?;
        let area = Area {
            devices: Default::default(),
            fs_uuid: guid()?,
            preset: self.preset,
            legs: legs.iter().map(|l| l.member.clone()).collect(),
            policy: Some(super::policy::LayoutPolicy::from_stage_a_preset(
                self.preset,
            )),
            striped: striped.then(super::records::StripedSafe::new),
            exclusive_folder: None,
        };
        // LVM assigns the actual VG UUID. Keep its temporary value out of
        // the authority until the single-PV VG is read back.
        for m in &mut members {
            m.vg_uuid.clear();
        }
        Ok(
            json!({"vmPoolWarning":durable.vm_warning()?,"request":self,"members":members,"contents":contents,"area":area,"legs":legs,"erases":"Everything on the selected disks will be erased."}),
        )
    }
}

fn gpt(m: &Member, sector: u64) -> Result<Vec<String>> {
    require(
        matches!(sector, 512 | 4096),
        "unsupported logical sector size",
    )?;
    Ok(vec![
        "-n".into(),
        format!("1:{}:+{}", (1 << 20) / sector, (64 << 20) / sector),
        "-t".into(),
        "1:9c3f4b8e-5a1d-4e7b-9b2a-7d3c1e5f6a10".into(),
        "-c".into(),
        "1:enzimos-rec".into(),
        "-u".into(),
        format!("1:{}", m.records_guid),
        "-n".into(),
        // The last usable GPT sector on a 512-byte disk need not end at
        // a 4 KiB boundary. Reserve the final MiB for the backup GPT.
        if m.luks.is_some() {
            let end = (m.disk.size_bytes / (1 << 20) - 1) * (1 << 20) / sector;
            format!("2:0:{}", end - 1)
        } else {
            "2:0:0".into()
        },
        "-t".into(),
        if m.luks.is_some() { "2:8309" } else { "2:8e00" }.into(),
        "-c".into(),
        "2:enzimos-pool".into(),
        "-u".into(),
        format!("2:{}", m.data_guid),
        m.disk.by_id.clone(),
    ])
}
pub(super) fn vg(pool: &str, m: &Member) -> String {
    format!("ez{pool}d{}", m.records_guid.replace('-', ""))
}
pub(super) fn report(pool: &str, m: &Member) -> Result<(String, u64)> {
    super::crypto::verify_mapper(m)?;
    let out = lvm_on(
        m,
        "pvs",
        &[
            "--noheadings",
            "--config",
            "report/binary_values_as_numeric=1",
            "--separator",
            "|",
            "-o",
            "pv_uuid,vg_name,vg_uuid,pv_count,vg_extent_count,vg_free_count,vg_tags,vg_autoactivation,vg_systemid",
            &pv(m),
        ],
    )?;
    let fields = out.trim().split('|').map(str::trim).collect::<Vec<_>>();
    require(
        fields.len() == 9
            && fields[0] == m.pv_uuid
            && fields[1] == vg(pool, m)
            && fields[3] == "1"
            && fields[6].split(',').any(|s| s == "enz_vg")
            && matches!(fields[7], "disabled" | "no" | "0")
            && !fields[8].is_empty(),
        "unexpected LVM configuration",
    )?;
    require(
        m.vg_uuid.is_empty() || m.vg_uuid == fields[2],
        "volume group changed",
    )?;
    Ok((fields[2].to_owned(), fields[5].parse().map_err(invalid)?))
}

fn init_member(
    pool: &str,
    m: &mut Member,
    enrollment: Option<&super::crypto::Enrollment>,
) -> Result<()> {
    let dev = pv(m);
    let name = vg(pool, m);
    let _hold = erase::records_partition(
        &m.disk,
        &m.records_guid,
        &m.data_guid,
        m.luks.is_some(),
        false,
        true,
    )?;
    require(
        m.luks.is_some() == enrollment.is_some(),
        "encryption plan changed",
    )?;
    if let Some(keys) = enrollment {
        keys.format(m)?;
    }
    command("lvmdevices", &["--devicesfile", DEVICES, "--adddev", &dev])?;
    super::linux::mutate_pv(
        m,
        "pvcreate",
        &[
            "--uuid",
            &m.pv_uuid,
            "--norestorefile",
            "--pvmetadatacopies",
            "2",
            "--metadatasize",
            "4194304b",
            "--dataalignment",
            "1m",
            &dev,
        ],
    )?;
    require(
        lvm("pvs", &["--noheadings", "-o", "pv_uuid", &dev])?.trim() == m.pv_uuid,
        "PV did not verify",
    )?;
    super::linux::mutate_pv(
        m,
        "vgcreate",
        &[
            "--physicalextentsize",
            "4m",
            "--setautoactivation",
            "n",
            "--addtag",
            "enz_vg",
            &name,
            &dev,
        ],
    )?;
    m.vg_uuid = report(pool, m)?.0;
    m.validate()
}

impl Store {
    pub fn provision(&mut self, state: &StateFiles, plan: &Value) -> Result<Revision> {
        let mut enrolled = None;
        self.prepare(state, plan, &mut enrolled).inspect_err(|_| {
            if let Some(pool) = &enrolled
                && let Err(e) = self.undo_provision(pool)
            {
                tracing::warn!(pool, %e, "unfinished pool not cleaned up");
            }
        })
    }

    /// Frees the name and the disks of a pool that could not be created. Disks
    /// are only erased once their partitions, volume group and records are found
    /// to be the ones made for this pool. Everything else stays for the owner.
    pub(super) fn undo_provision(&self, pool: &str) -> Result<()> {
        let there = |name: &str| self.journal.exists(&format!("pools/{pool}/{name}"));
        if there("formatted")? {
            return Ok(());
        }
        let plan: Value = self.journal.single(&format!("pools/{pool}/provision"))?;
        if !there("geometry")? {
            let members: Vec<Member> =
                serde_json::from_value(plan["members"].clone()).map_err(invalid)?;
            for m in &members {
                super::absence::close_volumes(pool, m)?;
            }
            return self.journal.quarantine(pool);
        }
        if !there("formatting")? {
            let (layout, _) = self.initial_geometry(pool)?;
            self.journal.replace(
                &format!("pools/{pool}/formatting"),
                &layout.areas[0].fs_uuid,
            )?;
        }
        self.discard_initial(pool)
    }

    fn prepare(
        &mut self,
        state: &StateFiles,
        plan: &Value,
        enrolled: &mut Option<String>,
    ) -> Result<Revision> {
        let req: Create = serde_json::from_value(plan["request"].clone()).map_err(invalid)?;
        req.check_encryption()?;
        let mut members: Vec<Member> =
            serde_json::from_value(plan["members"].clone()).map_err(invalid)?;
        let area: Area = serde_json::from_value(plan["area"].clone()).map_err(invalid)?;
        let disks = members.iter().map(|m| m.disk.clone()).collect::<Vec<_>>();
        let durable = state.durable_checked()?;
        durable.check_vm_warning(&plan["vmPoolWarning"])?;
        crate::vms::check_new_disks(state, disks.iter().map(|d| d.id.as_str()))?;
        require(
            valid_name(&req.name)
                && !durable.has_pool(&req.name)
                && !std::path::Path::new(crate::storage::POOL_ROOT)
                    .join(&req.name)
                    .try_exists()
                    .map_err(super::unavailable)?,
            "pool name in use",
        )?;
        let checked =
            pools::select_empty(&req.disks, &inventory::gather_with(&durable, Some(self))?)?;
        require(
            !members.is_empty()
                && members.len() <= 32
                && disks == checked
                && area.preset == req.preset
                && super::records::guid(&area.fs_uuid),
            "disk plan changed",
        )?;
        let mut ids = BTreeSet::new();
        for m in &members {
            let mut probe = m.clone();
            probe.vg_uuid = lvm_id()?;
            probe.validate()?;
            require(
                m.luks.is_some() == req.encrypted
                    && m.luks.as_ref().is_none_or(|c| ids.insert(&c.uuid))
                    && m.vg_uuid.is_empty()
                    && ids.insert(&m.records_guid)
                    && ids.insert(&m.data_guid)
                    && ids.insert(&m.pv_uuid),
                "duplicate provisioning identity",
            )?;
        }
        let legs = placement::place(
            req.preset,
            &members.iter().map(blank_space).collect::<Vec<_>>(),
            req.bytes,
        )?;
        require(
            req.preset != SmartPreset::Safe || legs.len() == members.len(),
            "not enough space on all selected disks",
        )?;
        check_creation(&area, &legs)?;
        require(
            plan["legs"] == json!(legs) && area.legs.iter().eq(legs.iter().map(|l| &l.member)),
            "leg plan changed",
        )?;
        let system = command("lvm", &["systemid"])?;
        require(
            system.lines().any(|l| {
                l.split_once(':')
                    .is_some_and(|(k, v)| k.trim() == "system ID" && !v.trim().is_empty())
            }),
            "LVM system ID unavailable",
        )?;
        let mut sectors = Vec::new();
        for m in &members {
            let sector = command("blockdev", &["--getss", &m.disk.by_id])?
                .trim()
                .parse()
                .map_err(invalid)?;
            gpt(m, sector)?;
            sectors.push(sector);
        }
        let pool = nonce()?;
        let enrollment = req
            .encrypted
            .then(|| super::crypto::Enrollment::create(&pool, &plan["request"]))
            .transpose()?;
        let pool = self.enroll(pool, plan, None)?;
        *enrolled = Some(pool.clone());
        if let Some(keys) = &enrollment {
            keys.persist(&self.journal, &pool)?;
        }
        super::failpoint("enrolled")?;
        let mut changes = erase::Changes::default();
        let prepared = erase::erase_all_held(plan, &disks, &mut changes)?;
        for ((m, held), sector) in members.iter_mut().zip(&prepared).zip(sectors) {
            erase::handoff(std::slice::from_ref(held), || {
                require(
                    command("blockdev", &["--getss", &m.disk.by_id])?.trim() == sector.to_string(),
                    "sector size changed",
                )?;
                let opts = gpt(m, sector)?;
                command(
                    "sgdisk",
                    &opts.iter().map(String::as_str).collect::<Vec<_>>(),
                )?;
                command("udevadm", &["settle", "--timeout=15"])?;
                init_member(&pool, m, enrollment.as_ref())?;
                // Newly partitioned free space may contain arbitrary data.
                // Initialization is part of this single approved erase only.
                let disk = RecordDisk::open(m.clone())?;
                disk.clear_slots(&disk.fingerprints()?)
            })
            .map_err(|e| changes.fail(e))?;
        }
        let layout = Layout {
            local: Default::default(),
            writers_active: None,
            active_writer_homes: Default::default(),
            name: req.name,
            members,
            retired: vec![],
            areas: vec![area],
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![],
            folders: vec![],
        };
        layout.validate_geometry(self.installation())?;
        self.journal
            .replace(&format!("pools/{pool}/geometry"), &layout)?;
        super::pause("initial-geometry");
        self.finish_provision(&pool)
    }

    /// Once every VG identity is durable, replay can finish the initial
    /// area. Do not retry an ambiguous disk erase or reformat an existing LV.
    pub(super) fn partial_format(&self, pool: &str) -> Result<bool> {
        Ok(self.journal.exists(&format!("pools/{pool}/formatting"))?
            && !self.journal.exists(&format!("pools/{pool}/formatted"))?)
    }

    // Before the first decision the geometry and the approved provisioning
    // request together identify the only containers we may open. A durable
    // discard receipt transfers that member to the wipe protocol.
    pub(super) fn initial_geometry(&self, pool: &str) -> Result<(Layout, Vec<Member>)> {
        let h = self.history(pool)?;
        require(
            h.settled()
                && !h.destroyed
                && h.tip().is_none()
                && h.origin.is_none()
                && self.pending_job(pool)?.is_none(),
            "not an initial enrollment",
        )?;
        let layout: Layout = self.journal.single(&format!("pools/{pool}/geometry"))?;
        layout.validate_geometry(self.installation())?;
        let plan: Value = self.journal.single(&format!("pools/{pool}/provision"))?;
        let req: Create = serde_json::from_value(plan["request"].clone()).map_err(invalid)?;
        let original: Vec<Member> =
            serde_json::from_value(plan["members"].clone()).map_err(invalid)?;
        require(
            layout.name == req.name
                && plan["area"] == json!(layout.areas.first())
                && layout.areas.len() == 1
                && original.len() == layout.members.len()
                && layout.members.iter().zip(&original).all(|(m, o)| {
                    let mut expected = o.clone();
                    expected.vg_uuid.clone_from(&m.vg_uuid);
                    expected == *m && o.vg_uuid.is_empty() && m.luks.is_some() == req.encrypted
                }),
            "creation identities changed",
        )?;
        super::activation::check_inventory(&layout.members)?;
        let mut remaining = Vec::new();
        for m in &layout.members {
            if self
                .journal
                .exists(&format!("pools/{pool}/discard-{}", m.records_guid))?
            {
                require(self.partial_format(pool)?, "unexpected discard receipt")?;
                continue;
            }
            RecordDisk::preview(m.clone())?.check_new(&h)?;
            remaining.push(m.clone());
        }
        Ok((layout, remaining))
    }

    pub(super) fn discard_candidates(&self, pool: &str) -> Result<Layout> {
        require(
            self.partial_format(pool)?,
            "not an interrupted initial format",
        )?;
        let (layout, remaining) = self.initial_geometry(pool)?;
        let a = &layout.areas[0];
        let formatting: String = self.journal.single(&format!("pools/{pool}/formatting"))?;
        require(a.fs_uuid == formatting, "initial format identity changed")?;
        for m in &remaining {
            report(pool, m)?;
            let lvs = lvm(
                "lvs",
                &[
                    "--all",
                    "--noheadings",
                    "--separator",
                    "|",
                    "-o",
                    "lv_name,lv_tags,segtype",
                    &vg(pool, m),
                ],
            )?;
            let expected = format!("a{}|enz_lv|linear", a.fs_uuid);
            require(
                lvs.trim().is_empty() || a.legs.contains(&m.records_guid) && lvs.trim() == expected,
                "unexpected initial volumes",
            )?;
        }
        Ok(layout)
    }

    pub(super) fn discard_initial(&self, pool: &str) -> Result<()> {
        let layout = self.discard_candidates(pool)?;
        for m in &layout.members {
            let key = format!("pools/{pool}/discard-{}", m.records_guid);
            let saved = if self.journal.exists(&key)? {
                Some(self.journal.single(&key)?)
            } else {
                report(pool, m)?;
                lvm_on(m, "vgchange", &["-an", &vg(pool, m)])?;
                report(pool, m)?;
                RecordDisk::preview(m.clone())?.check_new(&self.history(pool)?)?;
                None
            };
            super::crypto::close(m)?;
            erase::resume_wipe(&m.disk, [&m.records_guid, &m.data_guid], saved, |receipt| {
                self.journal.replace(&key, receipt)
            })?;
            super::pause("discard-initial");
        }
        self.journal.quarantine(pool)
    }

    pub fn finish_provision(&mut self, pool: &str) -> Result<Revision> {
        let h = self.history(pool)?;
        require(
            !h.destroyed && h.tip().is_none() && h.settled(),
            "pool is not awaiting provisioning",
        )?;
        let plan: Value = self.journal.single(&format!("pools/{pool}/provision"))?;
        let (mut layout, remaining) = self.initial_geometry(pool)?;
        super::crypto::open_members(&self.journal, pool, &remaining)?;
        require(
            !self.partial_format(pool)?,
            "interrupted format requires reviewed discard",
        )?;
        let [area] = layout.areas.as_slice() else {
            return Err(invalid("unexpected initial areas"));
        };
        let legs: Vec<placement::Leg> =
            serde_json::from_value(plan["legs"].clone()).map_err(invalid)?;
        require(
            area.legs.iter().eq(legs.iter().map(|l| &l.member)),
            "initial legs differ",
        )?;
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        for d in &disks {
            d.check_new(&h)?;
        }
        ensure_area(pool, &layout, area, &legs, Some(self), None)?;
        layout.areas[0].devices = super::activation::probe(pool, &layout, area)?.bindings;
        self.commit(
            pool,
            None,
            SmartOperation::SmartPoolCreate,
            &plan_digest(&plan),
            &layout,
            &disks,
        )
    }
}

#[test]
fn geometry_uses_logical_sector_size() {
    for size in [512, 4096] {
        let mut m = super::tests::member(1);
        m.records_guid = guid().unwrap();
        m.pv_uuid = lvm_id().unwrap();
        m.validate().unwrap();
        let args = gpt(&m, size).unwrap();
        assert_eq!(
            args[1],
            format!("1:{}:+{}", 1048576 / size, 67108864 / size)
        );
        assert!(args.contains(&format!("1:{}", m.records_guid)));
        assert_eq!(args.last(), Some(&m.disk.by_id));
        m.luks = Some(super::crypto::Container::new().unwrap());
        let encrypted = gpt(&m, size).unwrap();
        assert!(encrypted.contains(&"2:8309".to_string()));
        assert!(encrypted.contains(&format!(
            "2:0:{}",
            (m.disk.size_bytes - (1 << 20)) / size - 1
        )));
    }
}

fn ensure_area(
    pool: &str,
    layout: &Layout,
    area: &Area,
    legs: &[placement::Leg],
    initial: Option<&Store>,
    receipt: Option<(&Store, &str)>,
) -> Result<()> {
    require(
        area.legs.iter().eq(legs.iter().map(|l| &l.member)),
        "area reservation differs",
    )?;
    check_creation(area, legs)?;
    let (data, meta) = super::health::area_profiles(area, legs.len())?;
    let lv = format!("a{}", area.fs_uuid);
    let mut paths = Vec::new();
    let mut create = Vec::new();
    for leg in legs {
        let m = layout
            .members
            .iter()
            .find(|m| m.records_guid == leg.member)
            .ok_or_else(|| invalid("missing initial leg"))?;
        let group = vg(pool, m);
        let (_, free) = report(pool, m)?;
        lvm("vgchange", &["-ay", "--activationmode", "complete", &group])?;
        report(pool, m)?;
        let lvs = lvm("lvs", &["--all", "--noheadings", "-o", "lv_name", &group])?;
        let path = format!("/dev/{group}/{lv}");
        if !lvs.lines().any(|name| name.trim() == lv) {
            let space = Space {
                free_extents: free,
                ..blank_space(m)
            };
            require(
                leg.extents <= placement::available(&space)?,
                "recovery reserve unavailable",
            )?;
            create.push((m, group, leg.extents));
        }
        paths.push(path);
    }
    let mut created = BTreeMap::new();
    for (m, group, size) in create {
        super::linux::mutate_pv(
            m,
            "lvcreate",
            &[
                // Only newly allocated extents may contain residual signatures.
                "--wipesignatures",
                "y",
                "--yes",
                "--type",
                "linear",
                "-n",
                &lv,
                "-l",
                &size.to_string(),
                "--addtag",
                "enz_lv",
                &group,
            ],
        )?;
        if receipt.is_some() {
            let uuid = lvm_on(
                m,
                "lvs",
                &["--noheadings", "-o", "lv_uuid", &format!("{group}/{lv}")],
            )?;
            created.insert(m.records_guid.clone(), uuid.trim().to_owned());
        }
    }
    if let Some((store, id)) = receipt {
        require(created.len() == legs.len(), "new volume already existed")?;
        store
            .journal
            .replace(&format!("pools/{pool}/new-area-legs"), &(id, created))?;
    }
    super::boundary("allocated", 0);
    let mut formatted = 0;
    for (path, leg) in paths.iter().zip(legs) {
        let text = lvm(
            "lvs",
            &[
                "--noheadings",
                "--separator",
                "|",
                "--units",
                "b",
                "--nosuffix",
                "-o",
                "lv_size,segtype,lv_tags",
                path,
            ],
        )?;
        let f = text.split('|').map(str::trim).collect::<Vec<_>>();
        require(
            f.len() == 3
                && f[0].parse::<u64>().ok() == leg.extents.checked_mul(EXTENT)
                && f[1] == "linear"
                && f[2] == "enz_lv",
            "leg verification failed",
        )?;
        let sig = command("wipefs", &["--noheadings", "--output", "TYPE,UUID", path])?;
        if !sig.trim().is_empty() {
            require(
                sig.lines()
                    .all(|l| l.split_whitespace().eq(["btrfs", &area.fs_uuid])),
                "unexpected leg signature",
            )?;
            formatted += 1;
        }
    }
    if formatted == 0 {
        let mut args = vec![
            "-U",
            &area.fs_uuid,
            "-O",
            "block-group-tree,squota",
            "-d",
            data,
            "-m",
            meta,
        ];
        args.extend(paths.iter().map(String::as_str));
        if let Some(s) = initial {
            s.journal
                .replace(&format!("pools/{pool}/formatting"), &area.fs_uuid)?;
        }
        command("mkfs.btrfs", &args)?;
        super::pause("format");
    } else {
        require(formatted == legs.len(), "partly formatted area")?;
    }
    let mut uuids = BTreeSet::new();
    for path in &paths {
        let text = command("blkid", &["-p", "-o", "export", path])?;
        let field = |key: &str| text.lines().find_map(|s| s.strip_prefix(key));
        require(
            field("TYPE=") == Some("btrfs")
                && field("UUID=") == Some(&area.fs_uuid)
                && field("UUID_SUB=")
                    .is_some_and(|s| super::records::guid(s) && uuids.insert(s.to_owned())),
            "unexpected filesystem identity",
        )?;
    }

    let mut v = super::activation::probe(pool, layout, area)?;
    if area.striped() {
        let mut bound = area.clone();
        bound.devices = v.bindings;
        bound.validate_striped()?;
        v = super::activation::probe(pool, layout, &bound)?;
    }
    require(v.status.writable, "unexpected new filesystem profiles")?;
    if let Some(s) = initial {
        // A pool that can't be opened must not be recorded.
        let dir = super::activation::path(pool, &area.fs_uuid);
        super::activation::mount_point(&dir)?;
        let opened = v
            .mount("ro,nodev,nosuid,noexec,subvolid=5", &dir)
            .and_then(|()| super::guard::verified_unmount(&dir, &area.fs_uuid))
            .and_then(|()| super::failpoint("first-mount"));
        super::activation::remove_mount_point(std::path::Path::new(&dir));
        opened?;
        for m in &layout.members {
            super::linux::open_pv(m)?
                .sync_all()
                .map_err(super::unavailable)?;
        }
        s.journal
            .replace(&format!("pools/{pool}/formatted"), &area.fs_uuid)?;
    }
    Ok(())
}

use super::jobs::{Job, Observation, Provider, Step};
/// The folder that can lose files if this disk, which the pool goes on without,
/// is erased. The pool has a record of the disk for each time it was lost.
pub(super) fn needed_from(
    store: &Store,
    pool: &str,
    l: &Layout,
    old: &Member,
) -> Result<Option<String>> {
    for m in l.retired.iter().filter(|m| m.disk.id == old.disk.id) {
        let guid = &m.records_guid;
        for f in &l.folders {
            let mut mirrors = l.fast_mirrors.iter().filter(|fm| fm.fs_uuid == f.area);
            let newest = mirrors.try_fold(false, |found, fm| {
                let fm = std::slice::from_ref(fm);
                super::ssd_tier::holds_newest(pool, fm, &l.members, guid, &store.journal)
                    .map(|newest| found || newest.is_some())
            })?;
            let only_cache = l.caches(&f.area).any(|c| {
                c.cache_members.contains(guid)
                    && !c.exclusively_write_through()
                    && c.cache_members.iter().all(|m| l.lost(m))
            });
            let unreadable =
                l.home_uses(&f.area, |g| g == guid) && !l.home_readable(&f.area, |g| l.lost(g));
            let mut sets = l.parity_sets.iter().filter(|p| p.fs_uuid == f.area);
            let closed = sets.try_fold(false, |closed, p| {
                // A set that was cut off in a save only waits for a new disk.
                let waits = super::parity::rebuild::is_dirty(pool, &p.home_id);
                let needed = p.has_member(guid) && !waits;
                Ok(closed || needed && !super::parity::opened(pool, p)?)
            })?;
            if newest || only_cache || unreadable || closed {
                return Ok(Some(f.name.clone()));
            }
        }
    }
    Ok(None)
}

#[test]
fn a_disk_that_can_hold_the_newest_files_is_never_erased() {
    use super::{policy::CacheMode, ssd_tier::*};
    let (_dir, s, pool, mut l, _d, _f) = super::tests::setup();
    let area = l.areas[0].fs_uuid.clone();
    l.folders = vec![
        serde_json::from_value(
            json!({"id":"f","name":"docs","area":area,"subvolume_id":256,
            "subvolume_uuid":"u","retained_until":null,"snapshots":[],"grants":[]}),
        )
        .unwrap(),
    ];
    let old = l.members.remove(0);
    l.retired = vec![old.clone()];
    let needed = |l: &Layout| needed_from(&s, &pool, l, &old).unwrap().is_some();
    assert!(!needed(&l));

    let cache = json!({
        "homeId": area, "originUuid": area, "originSectors": 2048,
        "cacheMembers": [old.records_guid], "metaOffsetSectors": 0, "metaSectors": 1,
        "dataOffsetSectors": 1, "dataSectors": 1, "blockSizeSectors": 512, "metadataVersion": 2,
        "mode": CacheMode::WriteBack, "attachmentGeneration": 1,
        "ownership": CacheOwnership::Attached {
            attachment_generation: 1,
            mode: CacheMode::WriteBack,
            exclusively_writethrough: false,
        },
    });
    let mut cached = l.clone();
    cached.cache_attachments = vec![serde_json::from_value(cache).unwrap()];
    assert!(needed(&cached));

    let mut again = old.clone();
    again.records_guid = "again".into();
    l.fast_mirrors = vec![FastMirrorRecord {
        home_id: "h".into(),
        ssd_side: ["again".to_owned()].into(),
        hdd_side: [l.members[0].records_guid.clone()].into(),
        md_uuid: "md".into(),
        fs_uuid: area,
        exported_sectors: 1000,
        degraded_writer_epoch: false,
        saves_on: None,
        first_pass: None,
        marks: None,
    }];
    l.retired.push(again);
    // Nothing says yet which side is the newest.
    assert!(needed(&l));
    for (newest, kept) in [("ssd", true), ("hdd", false)] {
        let auth = FastMirrorAuthority {
            authoritative_side: newest.into(),
            fenced_peer_members: vec![],
            degraded_writer_epoch: 1,
            md_uuid: "md".into(),
            authoritative_members: vec![],
        };
        let path = fast_mirror_authority_path(&pool, "h");
        s.journal.replace(&path, &Some(auth)).unwrap();
        assert_eq!(needed(&l), kept);
    }

    // The mirror was rebuilt on other disks, but newer files are kept on this one.
    l.retired.pop();
    let kept = NewerCopy {
        disks: vec![old.clone()],
        folders: vec!["docs".into()],
        md_uuid: "md".into(),
        certain: true,
        opened: 1,
        copied: None,
    };
    assert!(!needed(&l));
    s.journal
        .replace(&newer_copy_path(&pool, "h"), &Some(kept))
        .unwrap();
    assert!(needed(&l));
}

fn still_owned(l: &Layout, id: &str) -> bool {
    l.retired
        .iter()
        .any(|m| m.disk.id == id && super::topology::member_in_use(l, &m.records_guid))
}

pub(super) fn reserve(
    store: &Store,
    state: &StateFiles,
    pool: &str,
    l: &Layout,
    p: &Value,
    kind: &str,
) -> Result<Value> {
    if kind == "smart-pool-disk-add" {
        require(l.members.len() < 32, "member limit")?;
        let id = p["disk"].as_str().ok_or_else(|| invalid("missing disk"))?;
        let durable = state.durable_checked()?;
        let mut inventory = inventory::gather_with(&durable, Some(store))?;
        // The old disk of this pool holds nothing that is still used, unless a
        // folder was lost with it.
        if let Some(old) = l.retired.iter().find(|m| m.disk.id == id) {
            if let Some(folder) = needed_from(store, pool, l, old)? {
                return Err(invalid(format!(
                    "This disk may hold the only or the newest files of {folder}, so it is not erased."
                )));
            }
            let before = store.left_before()?;
            for d in inventory
                .iter_mut()
                .filter(|d| d.disk.id == id && d.disk.serial == old.disk.serial && !d.silent)
            {
                if super::returned::still_holds(d, l, &before) {
                    return Err(invalid(format!(
                        "This disk was part of {} on another server. It {}.",
                        l.name,
                        super::returned::LEFT_BEFORE
                    )));
                }
                if durable.is_given_to_vm(d) {
                    return Err(invalid(
                        "This disk belongs to a virtual machine, so it is not erased. Take it out of the virtual machine first.",
                    ));
                }
                if !super::returned::still_ours(store, pool, d, l) {
                    return Err(invalid(format!(
                        "This disk no longer holds what {} wrote on it. Something else may have used it since, so it is not erased. If nothing on it is needed, delete its partitions on another computer first.",
                        l.name
                    )));
                }
                d.role = enzimos_server_protocol::DiskRole::Empty;
            }
        }
        let warning = if still_owned(l, id) {
            None
        } else {
            crate::vms::refuse_vm_erase(state, id)?;
            durable.vm_warning()?
        };
        let may_hold_copies = super::parity::rebuild::worth_keeping(&store.journal, pool, l)?
            .iter()
            .any(|m| m.disk.id == id);
        let disks = pools::select_empty(&[id.to_owned()], &inventory)?;
        require(
            p["confirm"] == disks[0].serial
                && !disks[0].serial.is_empty()
                && !l.members.iter().any(|m| m.disk.id == id),
            "confirm the new disk serial",
        )?;
        let mut reservation = json!({"vmPoolWarning":warning,"encrypted":l.members[0].luks.is_some(),"disk":disks[0],"contents":erase::review(&disks)?,"erases":true,"mayHoldCopies":may_hold_copies});
        if p["reuse"] == true {
            reservation["reuse"] = json!(true);
        }
        return Ok(reservation);
    }
    let preset: SmartPreset = serde_json::from_value(p["preset"].clone()).map_err(invalid)?;
    let selected = p
        .get("members")
        .map(|v| serde_json::from_value::<Vec<String>>(v.clone()).map_err(invalid))
        .transpose()?;
    let spaces = l
        .members
        .iter()
        .map(|m| {
            Ok(Space {
                free_extents: report(pool, m)?.1,
                ..blank_space(m)
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let bytes = p["bytes"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid("invalid area size"))?;
    let (legs, striped) = place_area(l, preset, &spaces, selected.as_deref(), bytes)?;
    let mut reservation = json!({"preset":preset,"legs":legs});
    if striped {
        reservation["striped"] = json!(super::records::StripedSafe::new());
    }
    // Reserve room for the eventual bindings before saving any intent.
    let (_, Step::NewArea { mut area, .. }) = allocation(kind, &reservation)? else {
        return Err(invalid("invalid area reservation"));
    };
    for leg in legs {
        area.devices.insert(
            leg.member,
            super::records::Device {
                uuid: guid()?,
                devid: u64::MAX,
                bytes: leg.extents * EXTENT,
            },
        );
    }
    let mut projected = l.clone();
    projected.areas.push(area);
    super::policy::check_record_budget(&projected, true)?;
    Ok(reservation)
}

pub(super) fn place_area(
    l: &Layout,
    preset: SmartPreset,
    spaces: &[Space],
    selected: Option<&[String]>,
    bytes: u64,
) -> Result<(Vec<placement::Leg>, bool)> {
    let repeated = l
        .areas
        .iter()
        .any(|a| a.preset == preset && a.exclusive_folder.is_none());
    require(
        !repeated || (selected.is_some() && preset != SmartPreset::Fast),
        "choose the disks for another mirrored area",
    )?;
    let candidates: Vec<_> = spaces
        .iter()
        .filter(|d| selected.is_none_or(|ids| ids.contains(&d.member)))
        .cloned()
        .collect();
    require(
        selected.is_none_or(|ids| ids.len() == candidates.len()),
        "unknown or repeated member",
    )?;
    let space_refusal = |error| {
        let count = candidates.len();
        if count < placement::copies(preset)
            || !placement::initial_capacity(preset, &candidates).is_ok_and(|limit| limit < bytes)
        {
            return error;
        }
        let overhead = l
            .members
            .iter()
            .filter(|m| candidates.iter().any(|d| d.member == m.records_guid))
            .map(member_overhead)
            .max()
            .unwrap_or_default();
        let minimum = placement::minimum_blank_disk(preset, count, bytes, overhead);
        invalid(format!(
            "These disks have too little free space for this protection. Choose disks with more free space or add disks of at least {} GB each.",
            minimum.div_ceil(1_000_000_000)
        ))
    };
    let legs = placement::place(preset, &candidates, bytes).map_err(space_refusal)?;
    if selected.is_some() && legs.len() != candidates.len() {
        return Err(space_refusal(invalid(
            "not enough space on all selected disks",
        )));
    }
    let chosen = candidates
        .iter()
        .filter(|d| legs.iter().any(|l| l.member == d.member))
        .cloned()
        .collect::<Vec<_>>();
    let striped = striped_candidate(preset, &chosen)?;
    require(
        !l.areas.iter().any(|a| {
            a.preset == preset
                && (!striped || a.striped())
                && a.exclusive_folder.is_none()
                && a.legs.len() == legs.len()
                && legs.iter().all(|leg| a.legs.contains(&leg.member))
        }),
        "this area already exists, grow it instead",
    )?;
    Ok((legs, striped))
}
pub(super) fn allocation(kind: &str, res: &Value) -> Result<(SmartOperation, Step)> {
    if kind == "smart-pool-disk-add" {
        let member = Member {
            disk: serde_json::from_value(res["disk"].clone()).map_err(invalid)?,
            luks: (res["encrypted"] == true)
                .then(super::crypto::Container::new)
                .transpose()?,
            records_guid: guid()?,
            data_guid: guid()?,
            pv_uuid: lvm_id()?,
            vg_uuid: String::new(),
        };
        Ok((
            SmartOperation::SmartPoolDiskAdd,
            Step::NewDisk {
                member: Box::new(member),
            },
        ))
    } else {
        let legs: Vec<placement::Leg> =
            serde_json::from_value(res["legs"].clone()).map_err(invalid)?;
        let preset: SmartPreset = serde_json::from_value(res["preset"].clone()).map_err(invalid)?;
        let area = Area {
            devices: Default::default(),
            fs_uuid: guid()?,
            preset,
            legs: legs.iter().map(|l| l.member.clone()).collect(),
            policy: Some(super::policy::LayoutPolicy::from_stage_a_preset(preset)),
            striped: serde_json::from_value(res["striped"].clone()).map_err(invalid)?,
            exclusive_folder: None,
        };
        check_creation(&area, &legs)?;
        Ok((
            SmartOperation::SmartPoolAreaCreate,
            Step::NewArea { area, legs },
        ))
    }
}
type Permission<'a> = (&'a StateFiles, &'a Value, Option<super::crypto::Enrollment>);
struct Allocation<'a> {
    permission: Option<Permission<'a>>,
    verified: bool,
}
fn enrolled(pool: &str, m: &Member) -> Result<Member> {
    let mut m = m.clone();
    m.vg_uuid = report(pool, &m)?.0;
    m.validate()?;
    Ok(m)
}
impl Provider for Allocation<'_> {
    fn persist(&mut self, j: &Job, step: &Step) -> Result<()> {
        match step {
            Step::NewDisk { member } => super::linux::open_pv(member)?
                .sync_all()
                .map_err(super::unavailable),
            Step::NewArea { .. } => {
                for m in &j.layout.members {
                    super::linux::open_pv(m)?
                        .sync_all()
                        .map_err(super::unavailable)?;
                }
                Ok(())
            }
            _ => Err(invalid("unexpected allocation")),
        }
    }
    fn observe(&mut self, j: &Job, step: &Step) -> Result<Observation> {
        Ok(match step {
            Step::NewArea { .. } if self.verified => Observation::After,
            Step::NewArea { .. } => Observation::Before,
            Step::NewDisk { .. } if self.permission.is_some() => Observation::Before,
            Step::NewDisk { member } => {
                let m = enrolled(&j.pool, member)?;
                require(
                    RecordDisk::open(m)?.slots_clear()?,
                    "new member is not blank",
                )?;
                Observation::After
            }
            _ => Observation::Ambiguous,
        })
    }
    fn apply(&mut self, store: &mut Store, j: &Job, step: &Step) -> Result<()> {
        match step {
            Step::NewArea { area, legs } => {
                ensure_area(&j.pool, &j.layout, area, legs, None, Some((store, &j.id)))?;
                self.verified = true;
            }
            Step::NewDisk { member } => {
                let (state, plan, keys) = self
                    .permission
                    .take()
                    .ok_or_else(|| invalid("erase cannot be retried"))?;
                let mut m = (**member).clone();
                require(
                    m.luks.is_some() == j.layout.members[0].luks.is_some(),
                    "incoming disk protection changed",
                )?;
                require(m.luks.is_some() == keys.is_some(), "disk key missing")?;
                let sector = command("blockdev", &["--getss", &m.disk.by_id])?
                    .trim()
                    .parse()
                    .map_err(invalid)?;
                let args = gpt(&m, sector)?;
                store
                    .journal
                    .replace(&format!("pools/{}/erase-{}", j.pool, j.id), &j.plan_digest)?;
                super::pause("add-marker");
                for old in j.layout.retired.iter().filter(|o| o.disk.id == m.disk.id) {
                    super::absence::close_volumes(&j.pool, old)?;
                }
                let reviewed = erase::reviewed(plan, &m.disk)?;
                // Erase signatures include the PV UUID but cannot detect a new VG.
                if plan["reuse"] != true
                    && j.layout.retired.iter().any(|old| old.disk.id == m.disk.id)
                    && !reviewed.partitions.is_empty()
                {
                    require(
                        super::returned::matches_disk(
                            &j.pool,
                            &m.disk.id,
                            &m.disk.by_id,
                            &j.layout,
                            false,
                        ) || super::returned::cut_off(store, &j.pool, &m.disk.id, &m.disk.by_id),
                        "The disk no longer matches the pool's records or cannot be read. It was not erased.",
                    )?;
                }
                let durable = state.durable_checked()?;
                if !still_owned(&j.layout, &m.disk.id) {
                    durable.check_vm_warning(&plan["vmPoolWarning"])?;
                    crate::vms::refuse_vm_erase(state, &m.disk.id)?;
                }
                let disks = inventory::gather_with(&durable, Some(store))?;
                require(
                    disks.iter().any(|d| {
                        d.disk.id == m.disk.id && !d.identity_shared && !durable.is_given_to_vm(d)
                    }),
                    "The disk is unavailable or belongs to a virtual machine.",
                )?;
                if plan["reuse"] == true {
                    super::again::stale(store, &j.pool, &j.layout, &m.disk.id, &m.disk.by_id)?;
                }
                let held = erase::erase_held(&m.disk, &reviewed)?;
                erase::handoff(&[held], || {
                    command(
                        "sgdisk",
                        &args.iter().map(String::as_str).collect::<Vec<_>>(),
                    )?;
                    command("udevadm", &["settle", "--timeout=15"])?;
                    super::pause("add-gpt");
                    init_member(&j.pool, &mut m, keys.as_ref())?;
                    let disk = RecordDisk::open(m)?;
                    disk.clear_slots(&disk.fingerprints()?)
                })?;
            }
            _ => return Err(invalid("unexpected allocation")),
        }
        Ok(())
    }
}
impl Store {
    /// Never infer ownership from a name, or erase a formatted volume.
    /// Old jobs and interrupted allocations may have no receipt at all.
    pub(super) fn reclaim_area(&self, job: &Job, area: &Area) -> Result<()> {
        let pool = &job.pool;
        let path = format!("pools/{pool}/new-area-legs");
        let (id, ids): (String, BTreeMap<String, String>) = self.journal.single(&path)?;
        require(
            id == job.id && ids.len() == area.legs.len(),
            "no allocation receipt",
        )?;
        let name = format!("a{}", area.fs_uuid);
        let rows = super::guard::query_lvs_select(&format!("lv_name={name}"))?;
        let members = &job.layout.members;
        let plan = super::guard::validate_lv_removal_batch(
            pool,
            members,
            &area.legs.iter().cloned().collect(),
            &name,
            Some("enz_lv"),
            &ids,
            &rows,
            Some(&job.layout),
            None,
        )?;
        for item in &plan {
            require(
                ids.get(&item.disk_guid) == Some(&item.lv_uuid),
                "unrecorded volume",
            )?;
            let m = members
                .iter()
                .find(|m| m.records_guid == item.disk_guid)
                .ok_or_else(|| invalid("missing member"))?;
            report(pool, m)?;
            let lv = format!("/dev/{}/{name}", item.vg_name);
            require(
                command(
                    "wipefs",
                    &["--no-act", "--noheadings", "--output", "TYPE", &lv],
                )?
                .trim()
                .is_empty(),
                "new area already formatted",
            )?;
        }
        super::guard::execute_validated_lv_removals(members, &plan)
    }

    pub(super) fn run_allocation(
        &mut self,
        j: &Job,
        permission: Option<Permission<'_>>,
    ) -> Result<()> {
        require(
            matches!(self.reconcile(&j.pool)?,super::Assembly::Fenced(ref id) if id==&j.id),
            "allocation not fenced",
        )?;
        if self.history(&j.pool)?.tip() == j.base.as_ref() {
            self.execute(
                j,
                &mut Allocation {
                    permission,
                    verified: false,
                },
            )?;
        }
        let mut next = j.layout.clone();
        match j.steps.as_slice() {
            [Step::NewDisk { member }] => next.members.push(enrolled(&j.pool, member)?),
            [Step::NewArea { area, .. }] => {
                let mut a = area.clone();
                a.devices = super::activation::probe(&j.pool, &next, &a)?.bindings;
                next.areas.push(a);
            }
            _ => return Err(invalid("bad reservation")),
        }
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        self.finish_folder(j, &next, &disks)
    }
}
