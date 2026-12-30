//! Offline replacement keeps ownership Attached. The decision, not a transient
//! kernel name, selects which copy of a RAID1 role may ever be opened.
use super::{
    Layout, Member, RecordDisk, Result, Revision, Store, guard, invalid,
    journal::Journal,
    linux::{command, mutate_pv},
    provision, require, ssd_tier as tier, unavailable,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::OpenOptions,
    io::{Read, Seek, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Spec {
    old: tier::CacheAttachmentRecord,
    source: String,
    target: String,
    bytes: u64,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Job {
    base: Revision,
    spec: Spec,
    digest: String,
    clean: bool,
    target_uuid: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    abort: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reviewed: Option<Revision>,
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/cache-replace-job")
}
pub(super) fn pending(s: &Store, pool: &str) -> Result<Option<Job>> {
    on_record(&s.journal, pool)
}
pub(super) fn on_record(j: &Journal, pool: &str) -> Result<Option<Job>> {
    if j.exists(&path(pool))? {
        j.single(&path(pool))
    } else {
        Ok(None)
    }
}
pub(super) fn check_free(l: &Layout, origin: &str, guids: &BTreeSet<String>) -> Result<()> {
    require(
        !l.areas
            .iter()
            .any(|a| a.fs_uuid == origin && a.legs.iter().any(|g| guids.contains(g)))
            && !l
                .parity_sets
                .iter()
                .any(|a| a.fs_uuid == origin && guids.iter().any(|g| a.has_member(g))),
        "origin and cache must use separate disks",
    )?;
    require(
        l.cache_attachments
            .iter()
            .all(|c| c.cache_members.is_disjoint(guids)),
        "SSD already belongs to a cache set",
    )
}
fn member<'a>(l: &'a Layout, g: &str) -> Result<&'a Member> {
    l.members
        .iter()
        .find(|m| m.records_guid == g)
        .ok_or_else(|| invalid("unknown cache SSD"))
}
fn find(pool: &str, m: &Member, name: &str) -> Result<Option<guard::DiscoveredLv>> {
    let vg = provision::vg(pool, m);
    let mut rows = guard::query_lvs_select(&format!("vg_name={vg} && lv_name={name}"))?;
    require(rows.len() <= 1, "ambiguous cache LV")?;
    Ok(rows.pop())
}
fn size(p: &str) -> Result<u64> {
    command("blockdev", &["--getsize64", p])?
        .trim()
        .parse()
        .map_err(invalid)
}
fn device(pool: &str, m: &Member, name: &str) -> String {
    format!("/dev/{}/{name}", provision::vg(pool, m))
}
fn verify(row: &guard::DiscoveredLv, uuid: &str, tag: &str) -> Result<()> {
    require(
        !uuid.is_empty() && row.lv_uuid == uuid && row.lv_tags.iter().any(|t| t == tag),
        "cache LV UUID or attachment tag changed",
    )
}
// Mapper names are shortened. Bind each live layer to the exact devices
// before allowing a stop, and verify the same chain after reconstruction.
fn kernel_name(device: &str) -> Result<String> {
    std::fs::canonicalize(device)
        .map_err(unavailable)?
        .file_name()
        .and_then(|v| v.to_str())
        .map(str::to_owned)
        .ok_or_else(|| invalid("invalid cache block device"))
}
fn backing(pool: &str, l: &Layout, ca: &tier::CacheAttachmentRecord) -> Result<()> {
    let home = &ca.home_id;
    let lv = tier::cache_lv_name(home);
    let mut legs = BTreeSet::new();
    for (idx, g) in ca.cache_members.iter().enumerate() {
        let dev = device(pool, member(l, g)?, &lv);
        if ca.cache_members.len() == 1 {
            legs.insert(dev);
            continue;
        }
        let name = tier::cache_integrity_name(pool, home, idx);
        let map = format!("/dev/mapper/{name}");
        let k = kernel_name(&map)?;
        let deps = std::fs::read_dir(format!("/sys/block/{k}/slaves"))
            .map_err(unavailable)?
            .map(|r| r.map(|e| e.file_name()))
            .collect::<std::io::Result<Vec<_>>>()
            .map_err(unavailable)?;
        require(
            deps.len() == 1 && deps[0].to_str() == Some(kernel_name(&dev)?.as_str()),
            "cache integrity device changed",
        )?;
        tier::verify_dm_integrity_zero_mismatches(&name)?;
        legs.insert(map);
    }
    let lower = if ca.cache_members.len() == 2 {
        let md = tier::cache_md_path(pool, home);
        let members = tier::read_md_members(&kernel_name(&md)?)?;
        let expected = legs
            .iter()
            .map(|p| kernel_name(p))
            .collect::<Result<BTreeSet<_>>>()?;
        require(
            members.len() == 2
                && expected.len() == 2
                && members.iter().all(|m| {
                    expected.contains(&m.kname) && m.state.split(',').any(|v| v == "in_sync")
                })
                && members.iter().any(|m| m.slot == "0")
                && members.iter().any(|m| m.slot == "1"),
            "cache RAID1 legs are not synchronized",
        )?;
        let detail = command("mdadm", &["--detail", "--export", &md])?;
        require(
            ca.cache_array_uuid.as_ref().is_some_and(|uuid| {
                detail
                    .lines()
                    .any(|s| s.strip_prefix("MD_UUID=") == Some(uuid))
            }),
            "cache mirror identity changed",
        )?;
        md
    } else {
        legs.pop_first()
            .ok_or_else(|| invalid("missing cache LV"))?
    };
    let dev = std::fs::read_to_string(format!("/sys/block/{}/dev", kernel_name(&lower)?))
        .map_err(unavailable)?;
    for (name, len, offset) in [
        (
            tier::cache_meta_linear_name(pool, home),
            ca.meta_sectors,
            ca.meta_offset_sectors,
        ),
        (
            tier::cache_data_linear_name(pool, home),
            ca.data_sectors,
            ca.data_offset_sectors,
        ),
    ] {
        let table = command("dmsetup", &["table", &name])?;
        require(
            table.trim() == format!("0 {len} linear {} {offset}", dev.trim()),
            "cache slice backing or extent changed",
        )?;
    }
    Ok(())
}

/// Every layer of a running cache is one that its record names.
pub(super) fn recorded(pool: &str, l: &Layout, ca: &tier::CacheAttachmentRecord) -> Result<()> {
    let name = tier::cache_lv_name(&ca.home_id);
    for g in &ca.cache_members {
        let row = find(pool, member(l, g)?, &name)?.ok_or_else(|| invalid("missing cache LV"))?;
        let uuid = ca.cache_lv_uuids.get(g).map_or("", String::as_str);
        verify(&row, uuid, &ca.lv_tag)?;
    }
    backing(pool, l, ca)?;
    let (origin, ..) = tier::resolve_cache_origin(pool, &ca.home_id, l)?;
    tier::verify_live_cache_table(pool, ca, &origin)
}

pub(super) fn review(pool: &str, l: &Layout, p: &Value) -> Result<Spec> {
    let old = l
        .cache_attachments
        .iter()
        .find(|c| p["homeId"] == c.home_id)
        .ok_or_else(|| invalid("no attached cache"))?;
    let source = p["member"]
        .as_str()
        .ok_or_else(|| invalid("missing member"))?;
    let target = p["target"]
        .as_str()
        .ok_or_else(|| invalid("missing target"))?;
    require(
        old.cache_members.contains(source)
            && old.finish_durable
            && !old.lv_tag.is_empty()
            && matches!(old.ownership,tier::CacheOwnership::Attached{attachment_generation,mode,..} if attachment_generation==old.attachment_generation && mode==old.mode),
        "replace requires a committed attached leg",
    )?;
    check_free(l, &old.origin_uuid, &BTreeSet::from([target.to_owned()]))?;
    let dst = member(l, target)?;
    require(
        super::backend::detect_member_media(dst) == super::preview::MediaKind::Ssd,
        "target must be an enrolled SSD",
    )?;
    let name = tier::cache_lv_name(&old.home_id);
    let (origin, uuid, mount) = tier::resolve_cache_origin(pool, &old.home_id, l)?;
    require(uuid == old.origin_uuid, "cache origin changed")?;
    tier::validate_cache_for_smb(pool, old, &origin, &mount, None)?;
    backing(pool, l, old)?;
    for g in &old.cache_members {
        let m = member(l, g)?;
        provision::report(pool, m)?;
        let row = find(pool, m, &name)?.ok_or_else(|| invalid("missing cache LV"))?;
        verify(
            &row,
            old.cache_lv_uuids
                .get(g)
                .ok_or_else(|| invalid("missing cache UUID"))?,
            &old.lv_tag,
        )?;
    }
    let bytes = size(&device(pool, member(l, source)?, &name))?;
    let (_, free) = provision::report(pool, dst)?;
    let space = super::placement::Space {
        free_extents: free,
        ..provision::blank_space(dst)
    };
    require(
        bytes > 0
            && bytes.div_ceil(super::placement::EXTENT) <= super::placement::available(&space)?,
        "insufficient free extents on replacement SSD",
    )?;
    require(
        find(pool, dst, &name)?.is_none(),
        "target cache LV already exists",
    )?;
    Ok(Spec {
        old: old.clone(),
        source: source.into(),
        target: target.into(),
        bytes,
    })
}

impl Spec {
    fn swapped(&self, uuid: &str) -> Result<tier::CacheAttachmentRecord> {
        let mut next = self.old.clone();
        require(
            self.source != self.target
                && !uuid.is_empty()
                && !next.cache_lv_uuids.values().any(|u| u == uuid)
                && next.cache_members.remove(&self.source)
                && next.cache_members.insert(self.target.clone())
                && next.cache_lv_uuids.remove(&self.source).is_some()
                && next
                    .cache_lv_uuids
                    .insert(self.target.clone(), uuid.to_owned())
                    .is_none(),
            "invalid cache replacement binding",
        )?;
        Ok(next)
    }
}
pub(super) fn start(
    s: Store,
    store_mount: &super::IntentMount,
    base: Revision,
    mut layout: Layout,
    spec: Spec,
    digest: String,
) -> Result<Value> {
    let pool = base.pool.clone();
    let ca = spec.old.clone();
    let (origin, _, mount) = tier::resolve_cache_origin(&pool, &ca.home_id, &layout)?;
    let mut job = Job {
        base,
        spec,
        digest,
        clean: false,
        target_uuid: None,
        abort: false,
        reviewed: None,
    };
    s.journal.replace(&path(&pool), &Some(&job))?;
    tier::drain_and_suspend_cache(&pool, &ca, &origin, &mount, &layout, &s.journal)?;
    job.clean = true;
    s.journal.replace(&path(&pool), &Some(&job))?;
    before_scan(&s, &pool, &layout, &job)?;
    let (src, dst) = match prepare(&s, &pool, &layout, &mut job) {
        Ok(pair) => pair,
        Err(e) => return failed(s, &pool, e),
    };
    // The durable fence and pool lease outlive the global Store lock. Other
    // pools can dispatch writes while the two exclusive LV handles are held.
    drop(s);
    let copied = resync(&src, &dst, job.spec.bytes);
    let mut s = Store::for_dispatch(store_mount.clone())?;
    require(
        pending(&s, &pool)?.as_ref() == Some(&job),
        "cache intent changed",
    )?;
    if let Err(e) = copied {
        return failed(s, &pool, e);
    }
    s.check_pool_admitted(&pool)?;
    s.check_loss(&pool)?;
    require(
        s.history(&pool)?.tip() == Some(&job.base),
        "cache decision changed during copy",
    )?;
    complete(&mut s, &pool, &mut layout, job)?;
    let next = layout
        .cache_attachments
        .iter()
        .find(|c| c.home_id == ca.home_id)
        .ok_or_else(|| invalid("missing replacement"))?;
    super::parity::session::mount_origin(&s.journal, &pool, &layout, &ca.home_id, false, || {
        let outcome =
            tier::assemble_cache_home(&pool, next, &origin, &mount, &layout, &s.journal, false)?;
        require(
            matches!(
                outcome,
                tier::CacheAssembleOutcome::Attached { degraded: false }
            ),
            "replacement cache not healthy",
        )?;
        backing(&pool, &layout, next)?;
        tier::validate_cache_for_smb(&pool, next, &origin, &mount, None)
    })?;
    Ok(
        json!({"pool":pool,"homeId":ca.home_id,"cacheMembers":next.cache_members,"attachmentGeneration":next.attachment_generation}),
    )
}

// A daemon crash can leave a suspended target that would block LVM scans.
// Do not let the generic detach recovery convert it to a bare origin.
pub(super) fn before_scan(s: &Store, pool: &str, l: &Layout, j: &Job) -> Result<()> {
    let old = &j.spec.old;
    require(j.base.pool == pool, "foreign cache replacement")?;
    if s.history(pool)?.tip() != Some(&j.base) {
        return Ok(());
    }
    require(
        l.cache_attachments.contains(old),
        "cache attachment changed",
    )?;
    let name = tier::cache_dm_name(pool, &old.home_id);
    if Path::new(&format!("/dev/mapper/{name}"))
        .try_exists()
        .map_err(unavailable)?
    {
        if !tier::dm_target_is_suspended(&name)? {
            require(!j.clean, "cache resumed during replacement")?;
            // No copy was started. Keep the original attached stack.
            return s.journal.replace(&path(pool), &None::<Job>);
        }
        let (origin, _, _) = tier::resolve_cache_origin(pool, &old.home_id, l)?;
        tier::verify_live_cache_table(pool, old, &origin)?;
        backing(pool, l, old)?;
        tier::parse_dm_cache_status(&command("dmsetup", &["status", &name])?)?
            .verify_clean_handoff_barrier(old.mode)?;
        tier::verify_origin_healthy(&origin, old.origin_sectors)?;
    }
    tier::stop_cache_kernel_stack_strict(pool, &old.home_id)?;
    if !j.clean {
        s.journal.replace(&path(pool), &None::<Job>)?;
    }
    Ok(())
}

fn resync(src: &str, dst: &str, bytes: u64) -> Result<()> {
    require(
        size(src)? == bytes && size(dst)? == bytes,
        "cache LV size changed",
    )?;
    let open = |p: &str, writable| {
        OpenOptions::new()
            .read(true)
            .write(writable)
            .custom_flags(libc::O_EXCL)
            .open(p)
            .map_err(unavailable)
    };
    let mut input = open(src, false)?;
    let mut output = open(dst, true)?;
    let mut buf = vec![0; 1024 * 1024];
    let mut left = bytes;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n]).map_err(unavailable)?;
        output.write_all(&buf[..n]).map_err(unavailable)?;
        left -= n as u64;
        if left <= bytes / 2 && left + n as u64 > bytes / 2 {
            super::pause("cache-resync");
            #[cfg(all(feature = "m0-guest", debug_assertions, not(test)))]
            super::failpoint_sticky("cache-copy")?;
        }
    }
    output.sync_all().map_err(unavailable)?;
    command("blockdev", &["--flushbufs", dst])?;
    input.rewind().map_err(unavailable)?;
    output.rewind().map_err(unavailable)?;
    let mut readback = vec![0; buf.len()];
    left = bytes;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        input.read_exact(&mut buf[..n]).map_err(unavailable)?;
        output.read_exact(&mut readback[..n]).map_err(unavailable)?;
        require(
            buf[..n] == readback[..n],
            "cache replacement readback mismatch",
        )?;
        left -= n as u64;
    }
    Ok(())
}

impl Job {
    // An adjudication can advance the record head without changing the cache.
    // Bind that exception to the exact reviewed parent and the winning LV set.
    fn reviewed_child(&self, tip: &Revision) -> bool {
        self.reviewed
            .as_ref()
            .is_some_and(|r| tip.parent.as_ref() == Some(&r.digest) && tip.pool == r.pool)
    }

    pub(super) fn original(&self, tip: &Revision, l: &Layout) -> bool {
        (tip == &self.base || (self.abort && self.reviewed_child(tip)))
            && l.cache_attachments.contains(&self.spec.old)
    }

    pub(super) fn review_loss(&self, tip: &Revision, l: &Layout) -> Result<bool> {
        let original = self.original(tip, l);
        let winner = if original {
            self.spec.old.clone()
        } else {
            require(
                !self.abort
                    && self.clean
                    && (tip.parent.as_ref() == Some(&self.base.digest) || self.reviewed_child(tip)),
                "unexpected cache decision",
            )?;
            self.spec.swapped(
                self.target_uuid
                    .as_deref()
                    .ok_or_else(|| invalid("missing replacement UUID"))?,
            )?
        };
        require(
            l.cache_attachments.contains(&winner)
                && winner.cache_members.iter().all(|g| member(l, g).is_ok()),
            "reconnect the committed cache legs before review",
        )?;
        Ok(original)
    }

    pub(super) fn adjudicate(mut self, s: &Store, tip: &Revision, l: &Layout) -> Result<()> {
        self.abort = self.review_loss(tip, l)?;
        self.reviewed = Some(tip.clone());
        s.journal.replace(&path(&tip.pool), &Some(self))
    }

    pub(super) fn cancel(mut self, s: &Store, pool: &str) -> Result<()> {
        let h = s.history(pool)?;
        require(
            h.settled()
                && h.tip()
                    .is_some_and(|r| r == &self.base || (self.abort && self.reviewed_child(r))),
            "cache cutover already decided",
        )?;
        self.abort = true;
        s.journal.replace(&path(pool), &Some(self))
    }
}

fn failed(mut s: Store, pool: &str, e: super::Refusal) -> Result<Value> {
    let j = pending(&s, pool)?.ok_or_else(|| invalid("missing cache replacement"))?;
    let old = j.spec.old.clone();
    j.cancel(&s, pool)?;
    let mut restore = || -> Result<()> {
        s.activate(pool, false)?;
        let l = s.verified_layout(pool)?;
        require(
            l.cache_attachments.contains(&old),
            "original attachment changed",
        )?;
        let (origin, _, mount) = tier::resolve_cache_origin(pool, &old.home_id, &l)?;
        backing(pool, &l, &old)?;
        tier::validate_cache_for_smb(pool, &old, &origin, &mount, None)
    };
    let status = match restore() {
        Ok(()) => "Original cache restored.".to_string(),
        Err(reason) => format!("Recovery requires review. {}", reason.1),
    };
    Err(unavailable(format!(
        "Cache replacement failed. {status} {}",
        e.1
    )))
}

// Never depend on successful I/O to the failed spare for restoration. An
// unidentified or unremovable LV stays outside the attachment and prevents
// reuse of that name. Only a journal-bound target can be reclaimed here.
fn discard_target(pool: &str, l: &Layout, j: &Job) -> Result<()> {
    let Some(uuid) = &j.target_uuid else {
        return Ok(());
    };
    let spec = &j.spec;
    let Some(dst) = l.members.iter().find(|m| m.records_guid == spec.target) else {
        return Ok(());
    };
    check_free(
        l,
        &spec.old.origin_uuid,
        &BTreeSet::from([spec.target.clone()]),
    )?;
    provision::report(pool, dst)?;
    let name = tier::cache_lv_name(&spec.old.home_id);
    let Some(row) = find(pool, dst, &name)? else {
        return Ok(());
    };
    verify(&row, uuid, &spec.old.lv_tag)?;
    let tag = format!("ezswap-{}", j.base.txid);
    guard::validate_lv_removal_batch(
        pool,
        &l.members,
        &BTreeSet::from([spec.target.clone()]),
        &name,
        Some(&tag),
        &[(spec.target.clone(), uuid.clone())].into(),
        &[row],
        Some(l),
        None,
    )?;
    mutate_pv(
        dst,
        "lvremove",
        &["-y", &format!("{}/{}", provision::vg(pool, dst), name)],
    )?;
    require(find(pool, dst, &name)?.is_none(), "spare LV still present")
}

fn rollback(s: &Store, pool: &str, j: &Job) -> Result<()> {
    let l = s.verified_layout(pool)?;
    require(
        s.history(pool)?.tip().is_some_and(|r| j.original(r, &l)),
        "cannot restore an obsolete cache",
    )?;
    let ca = &j.spec.old;
    for g in &ca.cache_members {
        let m = member(&l, g)?;
        provision::report(pool, m)?;
        let row = find(pool, m, &tier::cache_lv_name(&ca.home_id))?
            .ok_or_else(|| invalid("missing original cache LV"))?;
        verify(
            &row,
            ca.cache_lv_uuids
                .get(g)
                .ok_or_else(|| invalid("missing original cache UUID"))?,
            &ca.lv_tag,
        )?;
    }
    if let Err(e) = discard_target(pool, &l, j) {
        eprintln!("Cache spare left isolated for manual cleanup: {}", e.1);
    }
    s.journal.replace(&path(pool), &None::<Job>)
}

pub(super) fn finish(s: &mut Store, pool: &str, l: &mut Layout, mut j: Job) -> Result<()> {
    if j.abort {
        return rollback(s, pool, &j);
    }
    if s.history(pool)?.tip() == Some(&j.base)
        && let Err(e) =
            prepare(s, pool, l, &mut j).and_then(|(src, dst)| resync(&src, &dst, j.spec.bytes))
    {
        eprintln!("Cache replacement failed, restoring original: {}", e.1);
        let saved = pending(s, pool)?.ok_or_else(|| invalid("missing cache replacement"))?;
        saved.cancel(s, pool)?;
        return rollback(s, pool, &j);
    }
    complete(s, pool, l, j)
}

fn prepare(s: &Store, pool: &str, l: &Layout, j: &mut Job) -> Result<(String, String)> {
    require(j.clean && j.base.pool == pool, "unverified cache copy")?;
    let spec = &j.spec;
    let old = &spec.old;
    let name = tier::cache_lv_name(&old.home_id);
    let source = member(l, &spec.source)?.clone();
    let target = member(l, &spec.target)?.clone();
    let src_uuid = old
        .cache_lv_uuids
        .get(&spec.source)
        .ok_or_else(|| invalid("missing source UUID"))?;
    provision::report(pool, &source)?;
    provision::report(pool, &target)?;
    require(
        l.cache_attachments.contains(old),
        "replacement base changed",
    )?;
    check_free(l, &old.origin_uuid, &BTreeSet::from([spec.target.clone()]))?;
    verify(
        &find(pool, &source, &name)?.ok_or_else(|| invalid("missing source"))?,
        src_uuid,
        &old.lv_tag,
    )?;
    let tag = format!("ezswap-{}", j.base.txid);
    if find(pool, &target, &name)?.is_none() {
        require(j.target_uuid.is_none(), "replacement LV disappeared")?;
        mutate_pv(
            &target,
            "lvcreate",
            &[
                "-y",
                "-W",
                "y",
                "-Z",
                "y",
                "--addtag",
                "enz_lv",
                "--addtag",
                &old.lv_tag,
                "--addtag",
                &tag,
                "-n",
                &name,
                "-L",
                &format!("{}B", spec.bytes),
                &provision::vg(pool, &target),
            ],
        )?;
    }
    let row = find(pool, &target, &name)?.ok_or_else(|| invalid("missing new LV"))?;
    require(row.lv_tags.contains(&tag), "unowned replacement LV")?;
    verify(
        &row,
        j.target_uuid.as_ref().unwrap_or(&row.lv_uuid),
        &old.lv_tag,
    )?;
    spec.swapped(&row.lv_uuid)?;
    j.target_uuid = Some(row.lv_uuid);
    s.journal.replace(&path(pool), &Some(&*j))?;
    Ok((device(pool, &source, &name), device(pool, &target, &name)))
}

fn complete(s: &mut Store, pool: &str, l: &mut Layout, j: Job) -> Result<()> {
    require(j.clean && j.base.pool == pool, "unverified cache copy")?;
    let spec = &j.spec;
    let old = &spec.old;
    let name = tier::cache_lv_name(&old.home_id);

    let target = member(l, &spec.target)?.clone();
    let src_uuid = old
        .cache_lv_uuids
        .get(&spec.source)
        .ok_or_else(|| invalid("missing source UUID"))?;

    provision::report(pool, &target)?;
    let uuid = j
        .target_uuid
        .as_deref()
        .ok_or_else(|| invalid("missing target UUID"))?;
    verify(
        &find(pool, &target, &name)?.ok_or_else(|| invalid("missing replacement"))?,
        uuid,
        &old.lv_tag,
    )?;
    let next = spec.swapped(uuid)?;
    s.check_loss(pool)?;
    let h = s.history(pool)?;
    if h.tip() == Some(&j.base) {
        let source = member(l, &spec.source)?;
        provision::report(pool, source)?;
        require(l.cache_attachments.contains(old), "cache decision changed")?;
        verify(
            &find(pool, source, &name)?.ok_or_else(|| invalid("missing source"))?,
            src_uuid,
            &old.lv_tag,
        )?;
        let mut layout = l.clone();
        *layout
            .cache_attachments
            .iter_mut()
            .find(|c| *c == old)
            .ok_or_else(|| invalid("cache changed"))? = next.clone();
        let disks = layout
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        let revision = s.commit(
            pool,
            Some(&j.base),
            enzimos_server_protocol::SmartOperation::SmartPoolGrow,
            &j.digest,
            &layout,
            &disks,
        )?;
        *l = layout;
        drop(disks);
        if !super::writers::cohort::Cohort::lookup_all(pool).is_empty() {
            super::readiness::advance_writers(&j.base, &revision, l)?;
            super::writers::cohort::Cohort::advance_pool_heads(pool, &revision);
        }
        super::pause("cache-replace-decided");
    } else {
        require(
            h.tip()
                .is_some_and(|r| r.parent.as_ref() == Some(&j.base.digest) || j.reviewed_child(r)),
            "unexpected cache replacement decision",
        )?;
    }
    require(
        l.cache_attachments.contains(&next),
        "cache cutover not committed",
    )?;
    // A survivor decision can retire the old SSD after cutover. It is
    // then outside our authority even if it later comes back online.
    let Some(source) = l.members.iter().find(|m| m.records_guid == spec.source) else {
        require(
            j.reviewed.is_some() && l.retired.iter().any(|m| m.records_guid == spec.source),
            "missing previous cache member",
        )?;
        return s.journal.replace(&path(pool), &None::<Job>);
    };
    provision::report(pool, source)?;
    if let Some(row) = find(pool, source, &name)? {
        verify(&row, src_uuid, &old.lv_tag)?;
        guard::validate_lv_removal_batch(
            pool,
            &l.members,
            &BTreeSet::from([spec.source.clone()]),
            &name,
            Some(&old.lv_tag),
            &old.cache_lv_uuids,
            &[row],
            Some(l),
            None,
        )?;
        mutate_pv(
            source,
            "lvremove",
            &["-y", &format!("{}/{}", provision::vg(pool, source), name)],
        )?;
        require(
            find(pool, source, &name)?.is_none(),
            "old cache LV still exists",
        )?;
    }
    s.journal.replace(&path(pool), &None::<Job>)
}

#[cfg(test)]
mod tests {
    use super::super::policy::CacheMode;
    use super::*;
    fn sample(mode: CacheMode) -> Spec {
        let mut old = tier::CacheAttachmentRecord {
            home_id: "home".into(),
            origin_uuid: "origin".into(),
            origin_sectors: 2048,
            cache_members: BTreeSet::from(["old".into()]),
            cache_array_uuid: None,
            meta_offset_sectors: 0,
            meta_sectors: 32768,
            data_offset_sectors: 32768,
            data_sectors: 65536,
            block_size_sectors: 512,
            metadata_version: 2,
            mode,
            attachment_generation: 7,
            ownership: tier::CacheOwnership::Attached {
                attachment_generation: 7,
                mode,
                exclusively_writethrough: mode == CacheMode::WriteThrough,
            },
            finish_durable: true,
            lv_tag: "tag".into(),
            cache_lv_uuids: [("old".into(), "first".into())].into(),
        };
        if mode == CacheMode::WriteBack {
            old.cache_members.insert("peer".into());
            old.cache_lv_uuids.insert("peer".into(), "second".into());
            old.cache_array_uuid = Some("raid".into());
        }
        Spec {
            old,
            source: "old".into(),
            target: "spare".into(),
            bytes: 1 << 28,
        }
    }
    #[test]
    fn swap_only_changes_one_binding() {
        for mode in [CacheMode::WriteThrough, CacheMode::WriteBack] {
            let mut spec = sample(mode);
            let mut next = spec.swapped("third").unwrap();
            assert_eq!(next.cache_members.len(), spec.old.cache_members.len());
            assert_eq!(next.cache_lv_uuids.remove("spare").unwrap(), "third");
            next.cache_members.remove("spare");
            next.cache_members.insert("old".into());
            next.cache_lv_uuids.insert("old".into(), "first".into());
            assert_eq!(next, spec.old);
            assert!(spec.swapped("first").is_err());
            assert!(spec.swapped("").is_err());
            spec.source = "unknown".into();
            assert!(spec.swapped("third").is_err());
        }
        let mut spec = sample(CacheMode::WriteBack);
        spec.target = "peer".into();
        assert!(spec.swapped("third").is_err());
    }

    #[test]
    fn a_lost_cache_ssd_is_repaired_after_the_cache_is_off() {
        let (_dir, _s, _pool, mut layout, _d, _f) = super::super::tests::setup();
        let lost = "old".to_owned();
        layout.cache_attachments = vec![sample(CacheMode::WriteBack).old];
        let reason = super::super::backend::before_repair(&layout, &lost).unwrap();
        assert!(reason.starts_with("Turn off the SSD cache first"));
        layout.cache_attachments.clear();
        assert!(super::super::backend::before_repair(&layout, &lost).is_none());
    }
    #[test]
    fn loss_review_keeps_the_decided_cache_and_rejects_stale_bindings() {
        let spec = sample(CacheMode::WriteBack);
        let mut layout = Layout {
            local: Default::default(),
            name: "pool".into(),
            members: ["old", "peer", "spare"]
                .into_iter()
                .enumerate()
                .map(|(i, g)| {
                    let mut m = super::super::tests::member(i + 1);
                    m.records_guid = g.into();
                    m
                })
                .collect(),
            retired: vec![],
            areas: vec![],
            folders: vec![],
            parity_sets: vec![],
            fast_mirrors: vec![],
            cache_attachments: vec![spec.old.clone()],
            writers_active: None,
            active_writer_homes: Default::default(),
        };
        let base = Revision {
            pool: "pool".into(),
            installation: "test".into(),
            generation: 1,
            writer_epoch: 0,
            grant_epoch: 0,
            txid: "first".into(),
            parent: None,
            digest: "initial".into(),
            min_reader: 1,
            min_writer: 1,
        };
        let mut job = Job {
            base: base.clone(),
            spec,
            digest: "plan".into(),
            clean: true,
            target_uuid: Some("third".into()),
            abort: false,
            reviewed: None,
        };
        let child = Revision {
            parent: Some(base.digest.clone()),
            generation: 2,
            digest: "next".into(),
            ..base.clone()
        };
        let spare = layout.members.pop().unwrap();
        assert!(job.review_loss(&base, &layout).unwrap());
        assert!(job.review_loss(&child, &layout).is_err());
        job.abort = true;
        job.reviewed = Some(base.clone());
        assert!(job.original(&child, &layout));
        layout.cache_attachments[0] = job.spec.swapped("third").unwrap();
        assert!(!job.original(&child, &layout));
        job.abort = false;
        job.reviewed = None;
        assert!(job.review_loss(&child, &layout).is_err());
        layout.members.push(spare);
        assert!(!job.review_loss(&child, &layout).unwrap());
        job.target_uuid = Some("unrelated".into());
        assert!(job.review_loss(&child, &layout).is_err());
    }

    #[test]
    fn reclaim_requires_tag_and_uuid() {
        let row = guard::DiscoveredLv {
            vg_name: "vg".into(),
            lv_name: "lv".into(),
            lv_uuid: "current".into(),
            lv_tags: vec!["tag".into()],
        };
        assert!(verify(&row, "current", "tag").is_ok());
        assert!(verify(&row, "stale", "tag").is_err());
        assert!(verify(&row, "current", "other").is_err());
    }
}
