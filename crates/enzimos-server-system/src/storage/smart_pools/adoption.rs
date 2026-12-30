//! Adoption requires one state held by all surviving members.
//! The foreign head remains as the parent of the first local decision.
//! Foreign account grants never become local grants.
use super::linux::{DEVICES, command, lvm_on, pv};
use super::media::Slot;
use super::store::{Decision, History};
use super::{
    Layout, Member, RecordDisk, Result, Revision, Store, activation, assembly, invalid, require,
    unavailable,
};
use crate::operation::plan_digest;
use crate::storage::state::StateFiles;
use enzimos_server_protocol::SmartOperation;
use serde_json::{Value, json};

/// Finds the imported revision in one of the slots. The other may hold what a
/// power cut left there, but nothing newer that was decided.
pub(super) fn foreign(
    disk: &RecordDisk,
    base: &Revision,
    history: Option<&History>,
) -> Result<(usize, Layout)> {
    let mut found = None;
    for i in 0..2 {
        match disk.slot(i)? {
            Slot::Valid(h) if h.revision == *base => {
                require(found.is_none(), "duplicate import head")?;
                let bytes = disk.body(i, &h)?;
                require(
                    super::records::digest(&bytes) == base.digest,
                    "origin changed",
                )?;
                found = Some((i, super::records::decode(&bytes)?));
            }
            Slot::Empty | Slot::Corrupt(None) => {}
            Slot::Valid(h) | Slot::Corrupt(Some(h))
                if h.revision.pool == base.pool
                    && (h.revision.generation < base.generation
                        || !h.decided
                            && h.revision.generation == base.generation + 1
                            && h.revision.parent.as_ref() == Some(&base.digest)
                        || !h.decided && history.is_some_and(|s| s.aborted(&h.revision))) => {}
            _ => return Err(invalid("ambiguous foreign history")),
        }
    }
    found.ok_or_else(|| invalid("missing exact foreign decision"))
}

pub(super) fn review(s: &Store, state: &StateFiles, p: &Value) -> Result<Value> {
    let base: Revision = serde_json::from_value(p["revision"].clone()).map_err(invalid)?;
    base.validate()?;
    require(
        base.installation != s.installation() && base.generation < super::records::MAX_EPOCH,
        "not an adoptable foreign decision",
    )?;
    let found = super::found::complete(s, &base.pool)?;
    require(
        found.revision == base,
        "The disks of this pool changed. Look for pools again",
    )?;
    require(
        p["recovery"] == found.review(),
        "Review the connected disks and folders again",
    )?;
    let required = found
        .members
        .iter()
        .map(|(m, _)| m.clone())
        .collect::<Vec<_>>();
    let mut layout = found.layout;
    let mut retired = layout.retired.clone();
    retired.retain(|m| !required.contains(m));
    let origin = Decision {
        revision: base.clone(),
        required,
        released: layout
            .released()
            .into_iter()
            .filter(|id| retired.iter().any(|m| m.records_guid == *id))
            .collect(),
        retired,
    };
    let h = if s.enrolled_pools()?.contains(&base.pool) {
        let h = s.history(&base.pool)?;
        require(
            h.settled() && h.origin.as_ref() == Some(&origin),
            "pool already local",
        )?;
        Some(h)
    } else {
        None
    };
    if let Some(access) = p.get("restoredAccess") {
        require(
            h.as_ref().is_none_or(|history| history.tip().is_none())
                && access["name"] == layout.name
                && access["digest"] == p["restoreShares"],
            "review access again",
        )?;
        for folder in access["folders"]
            .as_array()
            .ok_or_else(|| invalid("missing folders"))?
        {
            require(
                layout.folders.iter().any(|f| {
                    f.retained_until.is_none() && super::backup::identity(f) == folder["identity"]
                }),
                "folder identity changed",
            )?;
        }
    }
    activation::check_inventory(&origin.required)?;
    let disks = layout
        .members
        .iter()
        .cloned()
        .map(RecordDisk::preview)
        .collect::<Result<Vec<_>>>()?;
    assembly::unique(&disks)?;
    for f in &mut layout.folders {
        f.grants.clear();
    }
    for d in &disks {
        require(
            super::found::project(&foreign(d, &base, h.as_ref())?.1, &layout.members)? == layout,
            "incomplete foreign pool",
        )?;
    }
    require(
        super::crypto::ready(&s.journal, &base.pool, &layout.members),
        "Enter the recovery key of this pool first",
    )?;
    super::found::settled(&base.pool, &layout)?;
    require(p["confirm"] == layout.name, "type the pool name")?;
    require(
        !state
            .durable_checked()?
            .pools
            .iter()
            .any(|other| other.name.eq_ignore_ascii_case(&layout.name))
            && !std::path::Path::new(crate::storage::POOL_ROOT)
                .join(&layout.name)
                .try_exists()
                .map_err(unavailable)?
            && (h.is_some() || s.check_new_name(&layout.name).is_ok()),
        "Another pool on this server already has this name",
    )?;
    layout.validate(s.installation())?;
    // Enforce host-wide admission caps against transient combined ledger (persistent + live `/run` rescue).
    // (persistent ledger + live `/run` rescue entries) before import plan succeeds.
    s.admission_ledger()?.admit_pool_layout_with_live_rescue(
        "import-preview",
        "preview",
        0,
        &layout,
    )?;
    Ok(
        json!({"params":p,"origin":origin,"layout":layout,"installation":s.installation(),"unmapped":true}),
    )
}
fn valid_system(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
/// The host that owns the volume group of a disk, which must be the recorded one.
pub(super) fn group_owner(pool: &str, m: &Member) -> Result<String> {
    let out = lvm_on(
        m,
        "pvs",
        &[
            "--foreign",
            "--readonly",
            "--noheadings",
            "--separator",
            "|",
            "-o",
            "pv_uuid,vg_uuid,vg_name,pv_count,vg_systemid",
            &pv(m),
        ],
    )?;
    let fields = out.trim().split('|').map(str::trim).collect::<Vec<_>>();
    let vg = super::provision::vg(pool, m);
    require(
        fields.len() == 5
            && fields[..4] == [m.pv_uuid.as_str(), m.vg_uuid.as_str(), vg.as_str(), "1"]
            && valid_system(fields[4]),
        "foreign PV identity differs",
    )?;
    Ok(fields[4].to_owned())
}
fn adopt_groups(pool: &str, l: &Layout) -> Result<()> {
    let out = command("lvm", &["systemid"])?;
    let local = out
        .trim()
        .strip_prefix("system ID:")
        .ok_or_else(|| invalid("missing host ID"))?
        .trim();
    require(valid_system(local), "invalid host ID")?;
    let mut changes = Vec::new();
    for m in &l.members {
        let _hold = RecordDisk::preview(m.clone())?;
        let path = pv(m);
        command("lvmdevices", &["--devicesfile", DEVICES, "--adddev", &path])?;
        let owner = group_owner(pool, m)?;
        if owner != local {
            let vg = super::provision::vg(pool, m);
            changes.push((m, vg, format!("local/extra_system_ids=[\"{owner}\"]")));
        }
    }
    for (m, vg, config) in changes {
        super::linux::mutate_pv(
            m,
            "vgchange",
            &["--yes", "--config", &config, "--systemid", local, &vg],
        )?;
    }
    for m in &l.members {
        super::provision::report(pool, m)?;
    }
    Ok(())
}
pub(super) fn unfinished(s: &Store, pool: &str, l: &Layout) -> Result<bool> {
    let h = s.history(pool)?;
    let Some(origin) = h.origin.as_ref() else {
        return Ok(false);
    };
    if h.destroyed
        || !h.settled()
        || s.pending_job(pool)?.is_some()
        || !l.local.missing.is_empty()
        || !h.tip().is_some_and(|r| {
            r.parent.as_ref() == Some(&origin.revision.digest)
                && r.generation == origin.revision.generation + 1
        })
    {
        return Ok(false);
    }
    Ok(pending(&s.journal, pool)?.as_ref() == Some(&origin.revision))
}

pub(super) fn pending(j: &super::journal::Journal, pool: &str) -> Result<Option<Revision>> {
    let path = format!("pools/{pool}/adopting");
    if j.exists(&path)? {
        j.single(&path)
    } else {
        Ok(None)
    }
}

pub(super) fn finish(s: &mut Store, pool: &str, l: &Layout) -> Result<()> {
    require(unfinished(s, pool, l)?, "no pending adoption")?;
    super::crypto::open_members(&s.journal, pool, &l.members)?;
    adopt_groups(pool, l)?;
    s.activate(pool, false)?;
    super::folders::put_back(&s.journal, pool, l)?;
    super::crypto::settle(&s.journal, pool, &l.members)?;
    s.journal
        .replace(&format!("pools/{pool}/adopting"), &None::<Revision>)
}

pub(super) fn perform(s: &mut Store, plan: &Value) -> Result<Value> {
    let revision: Revision =
        serde_json::from_value(plan["params"]["revision"].clone()).map_err(invalid)?;
    let pool = revision.pool.clone();
    let layout: Layout = serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
    let origin: Decision = serde_json::from_value(plan["origin"].clone()).map_err(invalid)?;
    // Admit against transient combined ledger (persistent + live `/run` rescue).
    // and persist ONLY durable imported pool obligations BEFORE enrolling or committing.
    let mut ledger = s.admission_ledger()?;
    ledger.admit_pool_layout_with_live_rescue(
        &pool,
        &origin.revision.txid,
        origin.revision.generation,
        &layout,
    )?;
    s.save_admission_ledger(&ledger)?;
    if !s.enrolled_pools()?.contains(&pool) {
        s.enroll_import(&origin, &layout.name)?;
    }
    super::crypto::adopt(&s.journal, &pool, &layout.members)?;
    for set in &layout.parity_sets {
        super::parity::session::adopt(&s.journal, &pool, set)?;
    }
    let disks = layout
        .members
        .iter()
        .cloned()
        .map(RecordDisk::open)
        .collect::<Result<Vec<_>>>()?;
    // Positive, per-pool recovery evidence. A failed VG probe after
    // completion is never authority to take ownership again.
    s.journal
        .replace(&format!("pools/{pool}/adopting"), &Some(&origin.revision))?;
    let r = s.commit(
        &pool,
        None,
        SmartOperation::SmartPoolImport,
        &plan_digest(plan),
        &layout,
        &disks,
    )?;
    drop(disks);
    super::failpoint("adopt-decision")?;
    finish(s, &pool, &layout)?;
    // An interrupted writer leaves read-only mounts until the normal
    // startup verification finishes. Do that before the first share.
    if plan["params"].get("restoredAccess").is_some()
        && !layout.unverified_homes().is_empty()
        && let Err(e) = s.activate_at_start(&pool)
    {
        tracing::warn!(%pool, %e, "imported folders still await verification");
        let mut result = json!(r);
        result["unshared"] = json!(
            plan["params"]["restoredAccess"]["folders"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|f| &f["identity"]["name"])
                .collect::<Vec<_>>()
        );
        return Ok(result);
    }
    Ok(json!(r))
}
