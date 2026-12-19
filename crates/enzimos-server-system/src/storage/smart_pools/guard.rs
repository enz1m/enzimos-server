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
use super::{Layout, Member, Result, invalid, require, unavailable};
use std::collections::{BTreeMap, BTreeSet};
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

/// Identity-verified unmount: verifies exact btrfs `fs_uuid` at `dir` before unmounting.
pub fn verified_unmount(dir: &str, expected_fs_uuid: &str) -> Result<()> {
    if !Path::new(dir).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    if !mounted(dir, expected_fs_uuid, 5)? {
        return Ok(());
    }
    command("umount", &[dir])?;
    require(
        !mounted(dir, expected_fs_uuid, 5)?,
        &format!("mount at {dir} still present after verified unmount"),
    )?;
    Ok(())
}

/// Identity-verified `mdadm --stop`: checks exact `UUID : {expected_uuid}` when recorded,
/// or verifies EVERY active component device in `mdadm --detail` belongs to `allowed_dm_names`.
pub fn verified_md_stop(
    md_dev: &str,
    expected_md_uuid: Option<&str>,
    allowed_dm_names: &BTreeSet<String>,
) -> Result<()> {
    if !Path::new(md_dev).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    let detail = command("mdadm", &["--detail", md_dev])?;
    if let Some(uuid) = expected_md_uuid {
        let matched = detail
            .lines()
            .any(|l| l.trim().strip_prefix("UUID :").is_some_and(|v| v.trim() == uuid));
        require(
            matched,
            &format!("refusing mdadm --stop on {md_dev}: UUID does not match '{uuid}'"),
        )?;
    } else {
        // Pre-UUID phase: verify every listed component device belongs to allowed_dm_names.
        let mut saw_component = false;
        for line in detail.lines() {
            if let Some(idx) = line.find("/dev/mapper/") {
                saw_component = true;
                let dev = line[idx + "/dev/mapper/".len()..]
                    .split_whitespace()
                    .next()
                    .unwrap_or("");
                require(
                    allowed_dm_names.contains(dev),
                    &format!("refusing mdadm --stop on {md_dev}: foreign component '{dev}'"),
                )?;
            }
        }
        require(
            saw_component,
            &format!("refusing mdadm --stop on {md_dev}: could not verify component ownership"),
        )?;
    }
    command("mdadm", &["--stop", md_dev])?;
    Ok(())
}

/// Identity-verified `integritysetup close`: verifies `dmsetup info` reports a `CRYPT-INTEGRITY-`
/// UUID (and matches `expected_dm_uuid` if recorded) before closing.
pub fn verified_dm_close(name: &str, expected_dm_uuid: Option<&str>) -> Result<()> {
    let mapper = format!("/dev/mapper/{name}");
    if !Path::new(&mapper).try_exists().map_err(unavailable)? {
        return Ok(());
    }
    let actual_uuid = command("dmsetup", &["info", "-c", "--noheadings", "-o", "uuid", name])?
        .trim()
        .to_owned();
    require(
        actual_uuid.starts_with("CRYPT-INTEGRITY-"),
        &format!("refusing integritysetup close on '{name}': not a dm-integrity mapping"),
    )?;
    if let Some(expected) = expected_dm_uuid {
        require(
            actual_uuid == expected,
            &format!(
                "refusing integritysetup close on '{name}': dm UUID mismatch (expected '{expected}', found '{actual_uuid}')"
            ),
        )?;
    }
    command("integritysetup", &["close", name])?;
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
    fn destructive_guard_rejects_foreign_vg_non_job_member_stale_uuid_unrelated_name_missing_tag_and_duplicate() {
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
}
