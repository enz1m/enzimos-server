//! Adoption requires a reviewed recovery inventory and unanimous media.
//! The foreign head remains as the parent of the first local decision.
//! Foreign account grants never become local grants.
use super::linux::{DEVICES, command, lvm, pv};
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

pub(super) fn foreign(
    disk: &RecordDisk,
    base: &Revision,
    history: Option<&History>,
) -> Result<(usize, Layout)> {
    let mut found = None;
    for i in 0..2 {
        match disk.slot(i)? {
            Slot::Empty => (),
            Slot::Valid(h) if h.decided && h.revision == *base => {
                require(found.is_none(), "duplicate import head")?;
                let bytes = disk.body(i, &h)?;
                require(
                    super::records::digest(&bytes) == base.digest,
                    "origin changed",
                )?;
                found = Some((i, super::records::decode(&bytes)?));
            }
            Slot::Valid(h)
                if h.decided
                    && h.revision.pool == base.pool
                    && h.revision.installation == base.installation
                    && h.revision.generation + 1 == base.generation
                    && Some(&h.revision.digest) == base.parent.as_ref() => {}
            Slot::Valid(h) if !h.decided && history.is_some_and(|s| s.aborted(&h.revision)) => (),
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
    let members: Vec<Member> = serde_json::from_value(p["members"].clone()).map_err(invalid)?;
    require((1..=32).contains(&members.len()), "invalid member count")?;
    require(
        members.iter().all(|m| m.luks.is_none()),
        "encrypted imports require the original intent store",
    )?;
    activation::check_inventory(&members)?;
    let h = if s.enrolled_pools()?.contains(&base.pool) {
        let h = s.history(&base.pool)?;
        require(
            !h.destroyed
                && h.tip().is_none()
                && h.settled()
                && h.origin.as_ref().is_some_and(|o| o.revision == base),
            "pool already local",
        )?;
        Some(h)
    } else {
        None
    };
    let disks = members
        .iter()
        .cloned()
        .map(RecordDisk::preview)
        .collect::<Result<Vec<_>>>()?;
    assembly::unique(&disks)?;
    let mut layout = None;
    for d in &disks {
        let (_, body) = foreign(d, &base, h.as_ref())?;
        require(
            body.members == members
                && body.areas.iter().all(|a| {
                    a.legs
                        .iter()
                        .all(|id| members.iter().any(|m| m.records_guid == *id))
                }),
            "incomplete foreign pool",
        )?;
        layout = Some(body);
    }
    let mut layout = layout.ok_or_else(|| invalid("no import layout"))?;
    require(
        p["confirm"] == layout.name
            && !state
                .durable_checked()?
                .pools
                .iter()
                .any(|other| other.name.eq_ignore_ascii_case(&layout.name))
            && !std::path::Path::new(crate::storage::POOL_ROOT)
                .join(&layout.name)
                .try_exists()
                .map_err(unavailable)?,
        "confirm a free pool name",
    )?;
    if h.is_none() {
        s.check_new_name(&layout.name)?;
    }
    for f in &mut layout.folders {
        f.grants.clear();
    }
    layout.validate(s.installation())?;
    // Blocker D: enforce host-wide admission caps against transient combined ledger
    // (persistent ledger + live `/run` rescue entries) before import plan succeeds.
    s.admission_ledger()?.admit_pool_layout_with_live_rescue(
        "import-preview",
        "preview",
        0,
        &layout,
    )?;
    for m in &layout.retired {
        require(
            !std::path::Path::new(&pv(m))
                .try_exists()
                .map_err(unavailable)?,
            "disconnect retired media",
        )?;
    }
    Ok(json!({"params":p,"layout":layout,"installation":s.installation(),"unmapped":true}))
}
fn valid_system(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
pub(super) fn adopt_groups(pool: &str, l: &Layout) -> Result<()> {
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
        let out = lvm(
            "pvs",
            &[
                "--foreign",
                "--noheadings",
                "--separator",
                "|",
                "-o",
                "pv_uuid,vg_uuid,vg_name,pv_count,vg_systemid",
                &path,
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
        if fields[4] != local {
            changes.push((m, vg, format!("local/extra_system_ids=[\"{}\"]", fields[4])));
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
    let path = format!("pools/{pool}/adopting");
    if h.destroyed
        || !h.settled()
        || s.pending_job(pool)?.is_some()
        || activation::degraded(l)
        || !s.journal.exists(&path)?
        || !h.tip().is_some_and(|r| {
            r.parent.as_ref() == Some(&origin.revision.digest)
                && r.generation == origin.revision.generation + 1
        })
    {
        return Ok(false);
    }
    let pending: Option<Revision> = s.journal.single(&path)?;
    Ok(pending.as_ref() == Some(&origin.revision))
}

pub(super) fn finish(s: &mut Store, pool: &str, l: &Layout) -> Result<()> {
    require(unfinished(s, pool, l)?, "no pending adoption")?;
    adopt_groups(pool, l)?;
    s.activate(pool, false)?;
    s.journal
        .replace(&format!("pools/{pool}/adopting"), &None::<Revision>)
}

pub(super) fn perform(s: &mut Store, plan: &Value) -> Result<Value> {
    let revision: Revision =
        serde_json::from_value(plan["params"]["revision"].clone()).map_err(invalid)?;
    let pool = revision.pool.clone();
    let layout: Layout = serde_json::from_value(plan["layout"].clone()).map_err(invalid)?;
    let origin = Decision {
        revision,
        required: layout.members.clone(),
        retired: layout.retired.clone(),
        released: layout.released(),
    };
    // Blocker D: admit against transient combined ledger (persistent + live `/run` rescue)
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
    Ok(json!(r))
}
