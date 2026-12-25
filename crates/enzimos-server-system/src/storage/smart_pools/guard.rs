//! Central destructive-action guard for Smart pools M-B1 rollback, reclaim, and teardown.
//!
//! Every `lvremove`, `mdadm --stop`, dm-integrity close, and unmount in M-B1 recovery
//! routes through this module. It validates the COMPLETE inventory before acting,
//! refuses on any foreign VG, non-job member, stale UUID, unrelated LV name, or
//! ambiguous binding, and removes LVs strictly via the `linux::mutate_pv` PV barrier
//! (zero direct `lvm("lvremove", ...)` fallbacks).

use super::linux::{command, lvm, mounted, mutate_pv};
use super::live_change::{DeviceChangeJob, ReclaimEntry, is_lv_referenced};
use super::provision::vg;
pub use super::ssd_tier::{
    TeardownAuthorization, TeardownPath, authorize_cache_teardown, verify_zero_holders,
};
use super::{Layout, Member, Result, invalid, require, unavailable};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

/// One LV row discovered from `lvs --noheadings --separator '|' -o vg_name,lv_name,lv_uuid,lv_tags`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredLv {
    pub vg_name: String,
    pub lv_name: String,
    pub lv_uuid: String,
    pub lv_tags: Vec<String>,
}

/// Complete, validated removal plan produced before any destructive command runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ValidatedLvRemoval {
    pub disk_guid: String,
    pub vg_name: String,
    pub lv_name: String,
    pub lv_uuid: String,
}

/// Pure inventory validator: validates EVERY discovered LV against exact pool membership,
/// job membership, expected LV name, unique binding, recorded UUIDs, and committed references.
/// Any conflict or foreign/unrelated LV aborts the ENTIRE batch before anything is touched.
#[allow(clippy::too_many_arguments)]
pub fn validate_lv_removal_batch(
    pool: &str,
    pool_members: &[Member],
    allowed_job_members: &BTreeSet<String>,
    expected_lv_name: &str,
    required_tag: Option<&str>,
    recorded_uuids: &BTreeMap<String, String>,
    discovered: &[DiscoveredLv],
    committed_layout: Option<&Layout>,
    active_job: Option<&DeviceChangeJob>,
) -> Result<Vec<ValidatedLvRemoval>> {
    require(!expected_lv_name.is_empty(), "empty expected LV name")?;
    let mut plan = Vec::with_capacity(discovered.len());
    let mut seen_members = BTreeSet::new();
    let mut seen_uuids = BTreeSet::new();

    for row in discovered {
        require(
            !row.vg_name.is_empty() && !row.lv_name.is_empty() && !row.lv_uuid.is_empty(),
            "malformed LV inventory row",
        )?;
        // 1. Exact LV name check (rejects unrelated LV names bearing a copied/stale tag).
        require(
            row.lv_name == expected_lv_name,
            &format!(
                "refusing destructive LV removal: unexpected LV name '{}' (expected '{}')",
                row.lv_name, expected_lv_name
            ),
        )?;
        // 1b. Required tag check (rejects LVs missing the expected ownership/job tag).
        if let Some(tag) = required_tag {
            require(
                row.lv_tags.iter().any(|t| t == tag),
                &format!(
                    "refusing destructive LV removal: LV '{}/{}' missing required tag '{tag}'",
                    row.vg_name, row.lv_name
                ),
            )?;
        }
        // 2. Exact VG -> pool member check (rejects foreign VGs, including same-name LV in another VG).
        let member = pool_members
            .iter()
            .find(|m| vg(pool, m) == row.vg_name)
            .ok_or_else(|| {
                invalid(format!(
                    "refusing destructive LV removal: VG '{}' does not belong to pool '{pool}'",
                    row.vg_name
                ))
            })?;
        // 3. Exact job member check (rejects non-job members of the same pool).
        require(
            allowed_job_members.contains(&member.records_guid),
            &format!(
                "refusing destructive LV removal: member '{}' is not part of this job",
                member.records_guid
            ),
        )?;
        // 4. Unique binding check (at most one LV per member and per UUID).
        require(
            seen_members.insert(member.records_guid.clone())
                && seen_uuids.insert(row.lv_uuid.clone()),
            &format!(
                "refusing destructive LV removal: duplicate/ambiguous binding on member '{}'",
                member.records_guid
            ),
        )?;
        // 5. Recorded UUID binding check (rejects stale/replaced LV UUIDs).
        if let Some(expected_uuid) = recorded_uuids.get(&member.records_guid) {
            require(
                expected_uuid == &row.lv_uuid,
                &format!(
                    "refusing destructive LV removal: lv_uuid mismatch on '{}' (expected '{}', found '{}')",
                    member.records_guid, expected_uuid, row.lv_uuid
                ),
            )?;
        }
        // 6. Committed layout / active job reference check (never remove a live/reattached leg).
        if let Some(layout) = committed_layout {
            let entry = ReclaimEntry {
                disk_guid: member.records_guid.clone(),
                vg_name: row.vg_name.clone(),
                lv_name: row.lv_name.clone(),
                lv_uuid: row.lv_uuid.clone(),
            };
            require(
                !is_lv_referenced(layout, active_job, &entry),
                &format!(
                    "refusing destructive LV removal: '{}/{}' is still referenced by committed layout or active job",
                    row.vg_name, row.lv_name
                ),
            )?;
        }
        plan.push(ValidatedLvRemoval {
            disk_guid: member.records_guid.clone(),
            vg_name: row.vg_name.clone(),
            lv_name: row.lv_name.clone(),
            lv_uuid: row.lv_uuid.clone(),
        });
    }

    Ok(plan)
}

/// Strictly query LVM for LVs matching a `--select` expression.
/// Never treats an LVM command failure as empty!
pub fn query_lvs_select(select: &str) -> Result<Vec<DiscoveredLv>> {
    let out = lvm(
        "lvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "-o",
            "vg_name,lv_name,lv_uuid,lv_tags",
            "--select",
            select,
        ],
    )?;
    let mut rows = Vec::new();
    for line in out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let fields: Vec<&str> = trimmed.split('|').map(str::trim).collect();
        require(fields.len() == 4, "malformed lvs output")?;
        let lv_tags = fields[3]
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
            .collect();
        rows.push(DiscoveredLv {
            vg_name: fields[0].to_owned(),
            lv_name: fields[1].to_owned(),
            lv_uuid: fields[2].to_owned(),
            lv_tags,
        });
    }
    Ok(rows)
}

/// Independently inventory LVs for a job across THREE orthogonal axes (Blocker B):
/// 1. `lv_tags={tag}` (catches foreign/unrelated LVs carrying a stale or copied tag)
/// 2. `vg_name={vg} && lv_name={expected_lv_name}` for every job member (catches recorded LVs missing their tag)
/// 3. `lv_uuid={uuid}` for every recorded UUID (catches renamed/moved/untagged recorded LVs)
///
/// Never treats an LVM failure as empty, and deduplicates exact `(vg_name, lv_name, lv_uuid)` rows.
pub fn inventory_job_lvs(
    pool: &str,
    pool_members: &[Member],
    allowed_job_members: &BTreeSet<String>,
    expected_lv_name: &str,
    job_tag: Option<&str>,
    recorded_uuids: &BTreeMap<String, String>,
) -> Result<Vec<DiscoveredLv>> {
    let mut merged: BTreeMap<(String, String, String), DiscoveredLv> = BTreeMap::new();
    let mut ingest = |rows: Vec<DiscoveredLv>| {
        for r in rows {
            let key = (r.vg_name.clone(), r.lv_name.clone(), r.lv_uuid.clone());
            merged.entry(key).or_insert(r);
        }
    };
    if let Some(tag) = job_tag {
        ingest(query_lvs_select(&format!("lv_tags={tag}"))?);
    }
    for guid in allowed_job_members {
        if let Some(m) = pool_members.iter().find(|m| &m.records_guid == guid) {
            let vg_name = vg(pool, m);
            ingest(query_lvs_select(&format!(
                "vg_name={vg_name} && lv_name={expected_lv_name}"
            ))?);
        }
    }
    for uuid in recorded_uuids.values() {
        if !uuid.is_empty() {
            ingest(query_lvs_select(&format!("lv_uuid={uuid}"))?);
        }
    }
    Ok(merged.into_values().collect())
}

/// Pure parser for the component device table at the bottom of `mdadm --detail`.
/// Extracts every component path (e.g. `/dev/mapper/...`, `/dev/sd...`, `/dev/loop...`)
/// and its slot number so ownership checks NEVER ignore non-`/dev/mapper/` components.
pub fn parse_md_detail_components(detail: &str) -> Result<Vec<(Option<usize>, String)>> {
    let mut in_table = false;
    let mut out = Vec::new();
    for line in detail.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("Number")
            && trimmed.contains("RaidDevice")
            && trimmed.contains("State")
        {
            in_table = true;
            continue;
        }
        if !in_table || trimmed.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if let Some(path) = tokens.iter().rev().find(|t| t.starts_with("/dev/")) {
            let slot = tokens.get(3).and_then(|s| s.parse::<usize>().ok());
            out.push((slot, (*path).to_owned()));
        }
    }
    Ok(out)
}

/// Resolve an `mdadm --detail` component path (`/dev/mapper/<name>` or `/dev/dm-<N>`)
/// to its exact device-mapper name, rejecting non-dm block devices like `/dev/sd*` or `/dev/loop*`.
pub fn resolve_md_component_dm_name(path: &str) -> Result<String> {
    if let Some(name) = path.strip_prefix("/dev/mapper/") {
        return Ok(name.to_owned());
    }
    if let Some(kname) = path.strip_prefix("/dev/")
        && kname.starts_with("dm-")
        && kname[3..].chars().all(|c| c.is_ascii_digit())
    {
        let sys_name = format!("/sys/block/{kname}/dm/name");
        let name = std::fs::read_to_string(&sys_name)
            .map_err(unavailable)?
            .trim()
            .to_owned();
        require(
            !name.is_empty(),
            &format!("empty dm name for kernel device '{path}'"),
        )?;
        return Ok(name);
    }
    Err(invalid(format!(
        "refusing mdadm action: non-mapper component '{path}'"
    )))
}

/// Pure validator for md component ownership: requires at least one component AND
/// requires EVERY component to resolve to a device-mapper name in `allowed_dm_names`.
pub fn validate_md_components(
    md_dev: &str,
    detail: &str,
    expected_md_uuid: Option<&str>,
    allowed_dm_names: &BTreeSet<String>,
) -> Result<()> {
    if let Some(uuid) = expected_md_uuid {
        let matched = detail.lines().any(|l| {
            l.trim()
                .strip_prefix("UUID :")
                .is_some_and(|v| v.trim() == uuid)
        });
        require(
            matched,
            &format!("refusing mdadm action on {md_dev}: UUID does not match '{uuid}'"),
        )?;
    }
    let components = parse_md_detail_components(detail)?;
    require(
        !components.is_empty(),
        &format!(
            "refusing mdadm action on {md_dev}: no verifiable component devices in mdadm --detail"
        ),
    )?;
    for (_, path) in &components {
        let name = resolve_md_component_dm_name(path)?;
        require(
            allowed_dm_names.contains(&name),
            &format!("refusing mdadm action on {md_dev}: foreign component '{path}' (dm '{name}')"),
        )?;
    }
    Ok(())
}

/// Return the canonical `major:minor` device number string for a block device path.
fn block_dev_maj_min(path: &str) -> Result<String> {
    let meta = std::fs::metadata(path).map_err(unavailable)?;
    let rdev = meta.rdev();
    let major = libc::major(rdev);
    let minor = libc::minor(rdev);
    Ok(format!("{major}:{minor}"))
}

/// Verify that dm-integrity mapping `name` has a `CRYPT-INTEGRITY-` UUID, matches
/// `expected_dm_uuid` when recorded, and is backed by `expected_backing_dev` (exact
/// `major:minor` via `/sys/block/<dm>/slaves/*`) when provided (Blocker B).
/// Returns `Ok(true)` if the mapper exists and verified, `Ok(false)` if absent.
pub fn verify_dm_identity(
    name: &str,
    expected_dm_uuid: Option<&str>,
    expected_backing_dev: Option<&str>,
) -> Result<bool> {
    let mapper = format!("/dev/mapper/{name}");
    if !Path::new(&mapper).try_exists().map_err(unavailable)? {
        return Ok(false);
    }
    let actual_uuid = command(
        "dmsetup",
        &["info", "-c", "--noheadings", "-o", "uuid", name],
    )?
    .trim()
    .to_owned();
    require(
        actual_uuid.starts_with("CRYPT-INTEGRITY-"),
        &format!("refusing dm-integrity action on '{name}': not a dm-integrity mapping"),
    )?;
    if let Some(expected) = expected_dm_uuid {
        require(
            actual_uuid == expected,
            &format!(
                "refusing dm-integrity action on '{name}': dm UUID mismatch (expected '{expected}', found '{actual_uuid}')"
            ),
        )?;
    }
    if let Some(backing) = expected_backing_dev {
        let canon = std::fs::canonicalize(&mapper).map_err(unavailable)?;
        let kname = canon
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| unavailable("unparseable dm kernel name"))?;
        let slaves_dir = format!("/sys/block/{kname}/slaves");
        let mut slaves = Vec::new();
        for entry in std::fs::read_dir(&slaves_dir).map_err(unavailable)? {
            let entry = entry.map_err(unavailable)?;
            let dev_file = entry.path().join("dev");
            let maj_min = std::fs::read_to_string(&dev_file)
                .map_err(unavailable)?
                .trim()
                .to_owned();
            slaves.push(maj_min);
        }
        require(
            slaves.len() == 1,
            &format!(
                "refusing dm-integrity action on '{name}': expected 1 backing slave, found {}",
                slaves.len()
            ),
        )?;
        require(
            Path::new(backing).try_exists().map_err(unavailable)?,
            &format!(
                "refusing dm-integrity action on '{name}': expected backing device '{backing}' is absent"
            ),
        )?;
        let expected_mm = block_dev_maj_min(backing)?;
        require(
            slaves[0] == expected_mm,
            &format!(
                "refusing dm-integrity action on '{name}': backing device mismatch (expected {backing} [{expected_mm}], found [{}])",
                slaves[0]
            ),
        )?;
    }
    Ok(true)
}

/// Pre-flight mount verification for teardown: verifies exact btrfs mount at `dir`
/// matches `expected_source` (canonical block device) AND `expected_fs_uuid` when recorded.
/// Returns `Ok(true)` if a verified matching mount is present, `Ok(false)` if not mounted.
pub fn verify_mount_for_teardown(
    dir: &str,
    expected_fs_uuid: Option<&str>,
    expected_source: Option<&str>,
) -> Result<bool> {
    if !Path::new(dir).try_exists().map_err(unavailable)? {
        return Ok(false);
    }
    let out = std::process::Command::new("findmnt")
        .args(["-rn", "-o", "SOURCE,FSTYPE", "--mountpoint", dir])
        .output()
        .map_err(unavailable)?;
    if !out.status.success() {
        return Ok(false);
    }
    let line = String::from_utf8(out.stdout).map_err(invalid)?;
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    require(
        parts.len() >= 2,
        &format!("malformed findmnt row for {dir}"),
    )?;
    let (src, fstype) = (parts[0], parts[1]);
    require(
        fstype == "btrfs",
        &format!("refusing teardown unmount at {dir}: unexpected fstype '{fstype}'"),
    )?;
    if let Some(exp_uuid) = expected_fs_uuid {
        require(
            crate::storage::btrfs_mounts::is(dir, exp_uuid, 5).map_err(unavailable)?,
            &format!("refusing teardown unmount at {dir}: not the top of '{exp_uuid}'"),
        )?;
    }
    if let Some(exp_src) = expected_source
        && Path::new(exp_src).try_exists().map_err(unavailable)?
    {
        let actual_mm = block_dev_maj_min(src)?;
        let expected_mm = block_dev_maj_min(exp_src)?;
        require(
            actual_mm == expected_mm,
            &format!(
                "refusing teardown unmount at {dir}: mount source '{src}' [{actual_mm}] != expected '{exp_src}' [{expected_mm}]"
            ),
        )?;
    }
    Ok(true)
}

/// Pre-flight verification for md array teardown (Blocker B).
/// Returns `Ok(true)` if `md_dev` exists and matches both UUID (if recorded) and ALL components.
pub fn verify_md_for_teardown(
    md_dev: &str,
    expected_md_uuid: Option<&str>,
    allowed_dm_names: &BTreeSet<String>,
) -> Result<bool> {
    if !Path::new(md_dev).try_exists().map_err(unavailable)? {
        return Ok(false);
    }
    let mut detail = command("mdadm", &["--detail", md_dev])?;
    if !detail.lines().any(|l| l.trim().starts_with("UUID :")) {
        // mdadm takes it from the disks. Once all of them have failed, only the
        // kernel still knows it.
        let real = std::fs::canonicalize(md_dev).map_err(unavailable)?;
        let name = real
            .file_name()
            .ok_or_else(|| invalid("unparseable md device"))?;
        let uuid = std::fs::read_to_string(Path::new("/sys/block").join(name).join("md/uuid"))
            .map_err(unavailable)?;
        detail.insert_str(0, &format!("UUID : {}\n", mdadm_uuid(&uuid)));
    }
    validate_md_components(md_dev, &detail, expected_md_uuid, allowed_dm_names)?;
    Ok(true)
}

/// The kernel's text of an array's UUID, written the way mdadm does it.
fn mdadm_uuid(kernel: &str) -> String {
    let digits: Vec<char> = kernel.trim().chars().filter(|c| *c != '-').collect();
    let parts: Vec<String> = digits.chunks(8).map(|part| part.iter().collect()).collect();
    parts.join(":")
}

/// Execute a validated LV removal batch strictly through `linux::mutate_pv` (PV flush barrier).
/// ZERO direct `lvm("lvremove", ...)` fallbacks exist here.
pub fn execute_validated_lv_removals(
    pool_members: &[Member],
    removals: &[ValidatedLvRemoval],
) -> Result<()> {
    for item in removals {
        let member = pool_members
            .iter()
            .find(|m| m.records_guid == item.disk_guid)
            .ok_or_else(|| {
                invalid(format!(
                    "refusing lvremove without verified pool member PV for '{}'",
                    item.disk_guid
                ))
            })?;
        let target = format!("{}/{}", item.vg_name, item.lv_name);
        mutate_pv(member, "lvremove", &["-qy", &target])?;
        let select = format!("lv_uuid={}", item.lv_uuid);
        let remaining = query_lvs_select(&select)?;
        require(
            remaining.is_empty(),
            &format!(
                "LV '{}' ({target}) still present in LVM metadata after mutate_pv lvremove",
                item.lv_uuid
            ),
        )?;
    }
    Ok(())
}

/// Identity-verified unmount: verifies exact btrfs `fs_uuid` (and optional source) at `dir`
/// before unmounting, and verifies absence after unmounting.
pub fn verified_unmount(dir: &str, expected_fs_uuid: &str) -> Result<()> {
    verified_unmount_opt(dir, Some(expected_fs_uuid), None)
}

/// Identity-verified unmount supporting optional `fs_uuid` (e.g. pre-commit teardown where
/// source `md_dev` is verified) and verifying complete unmount afterwards.
pub fn verified_unmount_opt(
    dir: &str,
    expected_fs_uuid: Option<&str>,
    expected_source: Option<&str>,
) -> Result<()> {
    if !verify_mount_for_teardown(dir, expected_fs_uuid, expected_source)? {
        return Ok(());
    }
    command("umount", &[dir])?;
    if let Some(uuid) = expected_fs_uuid {
        require(
            !mounted(dir, uuid, 5)?,
            &format!("mount at {dir} still present after verified unmount"),
        )?;
    } else {
        require(
            !verify_mount_for_teardown(dir, None, expected_source)?,
            &format!("mount at {dir} still present after verified unmount"),
        )?;
    }
    Ok(())
}

/// Identity-verified `mdadm --stop`: ALWAYS checks EVERY component device in `mdadm --detail`
/// belongs to `allowed_dm_names` AND checks exact `UUID : {expected_uuid}` when recorded.
pub fn verified_md_stop(
    md_dev: &str,
    expected_md_uuid: Option<&str>,
    allowed_dm_names: &BTreeSet<String>,
) -> Result<()> {
    if !verify_md_for_teardown(md_dev, expected_md_uuid, allowed_dm_names)? {
        return Ok(());
    }
    let started = std::time::Instant::now();
    // Programs that watch for new disks open an array for a moment.
    while let Err(e) = command("mdadm", &["--stop", md_dev]) {
        if started.elapsed().as_secs() >= 3 {
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    require(
        !Path::new(md_dev).try_exists().map_err(unavailable)?,
        &format!("md device {md_dev} still present after verified mdadm --stop"),
    )?;
    Ok(())
}

/// Identity-verified `integritysetup close`: verifies `dmsetup info` reports a `CRYPT-INTEGRITY-`
/// UUID, matches `expected_dm_uuid` when recorded, and verifies the backing device when provided.
pub fn verified_dm_close(
    name: &str,
    expected_dm_uuid: Option<&str>,
    expected_backing_dev: Option<&str>,
) -> Result<()> {
    if !verify_dm_identity(name, expected_dm_uuid, expected_backing_dev)? {
        return Ok(());
    }
    if !name.starts_with("ezr-") && super::checksums::unfinished(name) {
        super::checksums::close_unfinished(name)?;
    } else {
        command("integritysetup", &["close", name])?;
    }
    let mapper = format!("/dev/mapper/{name}");
    require(
        !Path::new(&mapper).try_exists().map_err(unavailable)?,
        &format!("dm-integrity mapping '{name}' still present after verified close"),
    )?;
    Ok(())
}

/// Closes the temporary mapping that a killed `integritysetup format` leaves
/// on its volume. Until then nothing can remove or format the volume. The
/// caller has verified that the volume belongs to an unfinished change.
pub fn close_unfinished_format(lv: &str) -> Result<()> {
    let real = std::fs::canonicalize(lv).map_err(unavailable)?;
    let kname = real
        .file_name()
        .ok_or_else(|| invalid("unparseable volume name"))?;
    let holders = Path::new("/sys/block").join(kname).join("holders");
    for entry in std::fs::read_dir(&holders).map_err(unavailable)? {
        let dir = entry.map_err(unavailable)?.path();
        let name = std::fs::read_to_string(dir.join("dm/name")).unwrap_or_default();
        let name = name.trim();
        if name.starts_with("temporary-cryptsetup-")
            && verify_dm_identity(name, Some(&format!("CRYPT-INTEGRITY-{name}")), Some(lv))?
        {
            // Fails while a format still runs.
            command("dmsetup", &["remove", name])?;
        }
    }
    Ok(())
}

/// Identity-verified `dmsetup remove` for Smart pools rescue/overlay device-mapper targets.
/// Verifies the mapping name starts with `expected_name_prefix` (and optional table target type)
/// before removing, and verifies absence afterwards.
pub fn verified_dm_remove(
    name: &str,
    expected_name_prefix: &str,
    expected_target_type: Option<&str>,
) -> Result<()> {
    require(
        name.starts_with(expected_name_prefix),
        &format!(
            "refusing dmsetup remove on '{name}': does not start with '{expected_name_prefix}'"
        ),
    )?;
    let mapper = format!("/dev/mapper/{name}");
    if !Path::new(&mapper).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    if let Some(target) = expected_target_type {
        let table = command("dmsetup", &["table", name])?;
        let matches = table
            .lines()
            .all(|l| l.split_whitespace().nth(2) == Some(target));
        require(
            !table.trim().is_empty() && matches,
            &format!("refusing dmsetup remove on '{name}': table target is not '{target}'"),
        )?;
    }
    command("dmsetup", &["remove", name])?;
    require(
        !Path::new(&mapper).try_exists().map_err(unavailable)?,
        &format!("dm mapping '{name}' still present after verified dmsetup remove"),
    )?;
    Ok(())
}

/// Identity-verified deferred `dmsetup remove --deferred` for own just-created `ez-rescue-*`
/// Stage A recovery snapshots whose lifetime follows mount teardown.
pub fn verified_dm_remove_deferred(
    name: &str,
    expected_name_prefix: &str,
    expected_target_type: Option<&str>,
) -> Result<()> {
    require(
        name.starts_with(expected_name_prefix),
        &format!(
            "refusing deferred dmsetup remove on '{name}': does not start with '{expected_name_prefix}'"
        ),
    )?;
    let mapper = format!("/dev/mapper/{name}");
    if !Path::new(&mapper).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    if let Some(target) = expected_target_type {
        let table = command("dmsetup", &["table", name])?;
        let matches = table
            .lines()
            .all(|l| l.split_whitespace().nth(2) == Some(target));
        require(
            !table.trim().is_empty() && matches,
            &format!(
                "refusing deferred dmsetup remove on '{name}': table target is not '{target}'"
            ),
        )?;
    }
    command("dmsetup", &["remove", "--deferred", name])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (String, Vec<Member>, BTreeSet<String>, String) {
        let pool = "0123456789abcdef0123456789abcdef".to_owned();
        let m1 = super::super::tests::member(1);
        let m2 = super::super::tests::member(2);
        let m3 = super::super::tests::member(3);
        let m4 = super::super::tests::member(4); // non-job pool member
        let job_members = BTreeSet::from([
            m1.records_guid.clone(),
            m2.records_guid.clone(),
            m3.records_guid.clone(),
        ]);
        let lv = "p11111111111111111111111111111111".to_owned();
        (pool, vec![m1, m2, m3, m4], job_members, lv)
    }

    #[test]
    fn destructive_guard_rejects_foreign_vg_non_job_member_stale_uuid_unrelated_name_missing_tag_and_duplicate()
     {
        let (pool, members, job_members, lv) = setup();
        let vg1 = vg(&pool, &members[0]);
        let vg4 = vg(&pool, &members[3]);
        let recorded = BTreeMap::from([(members[0].records_guid.clone(), "uuid-1".into())]);
        let tags = vec!["enz_lv".to_owned(), "enz_pc_test".to_owned()];

        // 1. Valid exact match passes
        let ok = validate_lv_removal_batch(
            &pool,
            &members,
            &job_members,
            &lv,
            Some("enz_pc_test"),
            &recorded,
            &[DiscoveredLv {
                vg_name: vg1.clone(),
                lv_name: lv.clone(),
                lv_uuid: "uuid-1".into(),
                lv_tags: tags.clone(),
            }],
            None,
            None,
        );
        assert_eq!(ok.unwrap().len(), 1);

        // 2. Foreign VG (including same-name LV in another VG) -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[DiscoveredLv {
                    vg_name: "foreign_vg".into(),
                    lv_name: lv.clone(),
                    lv_uuid: "uuid-foreign".into(),
                    lv_tags: tags.clone(),
                }],
                None,
                None,
            )
            .is_err()
        );

        // 3. Non-job member of the SAME pool -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[DiscoveredLv {
                    vg_name: vg4,
                    lv_name: lv.clone(),
                    lv_uuid: "uuid-4".into(),
                    lv_tags: tags.clone(),
                }],
                None,
                None,
            )
            .is_err()
        );

        // 4. Stale / conflicting UUID on a valid job member -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[DiscoveredLv {
                    vg_name: vg1.clone(),
                    lv_name: lv.clone(),
                    lv_uuid: "uuid-stale".into(),
                    lv_tags: tags.clone(),
                }],
                None,
                None,
            )
            .is_err()
        );

        // 5. Unrelated LV name on a valid job member -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[DiscoveredLv {
                    vg_name: vg1.clone(),
                    lv_name: "unrelated_lv".into(),
                    lv_uuid: "uuid-1".into(),
                    lv_tags: tags.clone(),
                }],
                None,
                None,
            )
            .is_err()
        );

        // 6. Missing required tag -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[DiscoveredLv {
                    vg_name: vg1.clone(),
                    lv_name: lv.clone(),
                    lv_uuid: "uuid-1".into(),
                    lv_tags: vec!["enz_lv".to_owned()],
                }],
                None,
                None,
            )
            .is_err()
        );

        // 7. Duplicate binding on the same member -> REFUSED
        assert!(
            validate_lv_removal_batch(
                &pool,
                &members,
                &job_members,
                &lv,
                Some("enz_pc_test"),
                &recorded,
                &[
                    DiscoveredLv {
                        vg_name: vg1.clone(),
                        lv_name: lv.clone(),
                        lv_uuid: "uuid-1".into(),
                        lv_tags: tags.clone(),
                    },
                    DiscoveredLv {
                        vg_name: vg1,
                        lv_name: lv.clone(),
                        lv_uuid: "uuid-1b".into(),
                        lv_tags: tags,
                    },
                ],
                None,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn the_kernels_uuid_of_an_array_is_the_one_on_record() {
        assert_eq!(
            mdadm_uuid("45b1f64d-b1e5-8753-87e7-e45aaa7f586d\n"),
            "45b1f64d:b1e58753:87e7e45a:aa7f586d"
        );
    }

    #[test]
    fn md_component_validation_rejects_non_mapper_and_foreign_components_even_with_matching_uuid() {
        let allowed = BTreeSet::from([
            "ezp-a-0".to_owned(),
            "ezp-a-1".to_owned(),
            "ezp-a-2".to_owned(),
        ]);
        let uuid = "11111111:22222222:33333333:44444444";
        let clean_detail = format!(
            "        UUID : {uuid}\n\
    Number   Major   Minor   RaidDevice State\n\
       0     254        0        0      active sync   /dev/mapper/ezp-a-0\n\
       1     254        1        1      active sync   /dev/mapper/ezp-a-1\n\
       2     254        2        2      active sync   /dev/mapper/ezp-a-2\n"
        );
        validate_md_components("/dev/md/test", &clean_detail, Some(uuid), &allowed).unwrap();

        // Non-mapper component (/dev/sdb1) MUST be rejected even when UUID matches and other rows match!
        let non_mapper_detail = format!(
            "        UUID : {uuid}\n\
    Number   Major   Minor   RaidDevice State\n\
       0     254        0        0      active sync   /dev/mapper/ezp-a-0\n\
       1       8       17        1      active sync   /dev/sdb1\n"
        );
        assert!(
            validate_md_components("/dev/md/test", &non_mapper_detail, Some(uuid), &allowed)
                .is_err()
        );

        // Foreign mapper component MUST be rejected even when UUID matches!
        let foreign_mapper_detail = format!(
            "        UUID : {uuid}\n\
    Number   Major   Minor   RaidDevice State\n\
       0     254        0        0      active sync   /dev/mapper/ezp-a-0\n\
       1     254        9        1      active sync   /dev/mapper/ezp-foreign-1\n"
        );
        assert!(
            validate_md_components("/dev/md/test", &foreign_mapper_detail, Some(uuid), &allowed)
                .is_err()
        );
    }
}
