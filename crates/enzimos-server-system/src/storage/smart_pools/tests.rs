use super::media::Slot;
use super::records::{decode, digest, encode};
use super::*;
use crate::storage::pools::PlannedDisk;
use enzimos_server_protocol::{SmartOperation::*, SmartPreset};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use tempfile::{TempDir, tempdir, tempfile};

pub(super) fn member(i: usize) -> Member {
    Member {
        disk: PlannedDisk {
            id: format!("serial-{i}"),
            by_id: format!("/dev/disk/by-id/ata-test-{i}"),
            model: "test".into(),
            serial: format!("test{i}"),
            size_bytes: 1 << 30,
        },
        records_guid: format!("00000000-0000-0000-0000-{i:012x}"),
        luks: None,
        data_guid: format!("10000000-0000-0000-0000-{i:012x}"),
        pv_uuid: format!("ABCDEF-abcd-abcd-abcd-abcd-abcd-{i:06}"),
        vg_uuid: format!("BACDEF-abcd-abcd-abcd-abcd-abcd-{i:06}"),
    }
}
fn disk(m: &Member) -> (RecordDisk, File) {
    let f = tempfile().unwrap();
    f.set_len(64 << 20).unwrap();
    (RecordDisk::fixture(m.clone(), f.try_clone().unwrap()), f)
}
pub(super) fn setup() -> (TempDir, Store, String, Layout, Vec<RecordDisk>, Vec<File>) {
    let dir = tempdir().unwrap();
    let mut store = Store::fixture(dir.path(), true).unwrap();
    let pool = store.new_pool().unwrap();
    let members = vec![member(1), member(2)];
    let (disks, files) = members.iter().map(disk).unzip();
    let area = Area {
        devices: members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                (
                    m.records_guid.clone(),
                    records::Device {
                        devid: 1 + i as u64,
                        uuid: format!("30000000-0000-0000-0000-{i:012x}"),
                        bytes: 512 << 20,
                    },
                )
            })
            .collect(),
        fs_uuid: "20000000-0000-0000-0000-000000000001".into(),
        preset: SmartPreset::Safe,
        legs: members.iter().map(|m| m.records_guid.clone()).collect(),
        policy: None,
        striped: None,
        exclusive_folder: None,
    };
    let layout = Layout {
        local: Default::default(),
        writers_active: None,
        active_writer_homes: Default::default(),
        name: "pool".into(),
        members,
        retired: vec![],
        areas: vec![area],
        parity_sets: vec![],
        fast_mirrors: vec![],
        cache_attachments: vec![],
        folders: vec![],
    };
    (dir, store, pool, layout, disks, files)
}
pub(super) fn create(s: &mut Store, p: &str, l: &Layout, d: &[RecordDisk]) -> Result<Revision> {
    s.commit(p, None, SmartPoolCreate, &digest(b"create"), l, d)
}
fn slot(d: &RecordDisk, i: usize) -> Box<media::Header> {
    let Slot::Valid(h) = d.slot(i).unwrap() else {
        panic!("missing record")
    };
    h
}
#[test]
fn writer_homes_require_all_distinct_equal_bindings() {
    let (_, _, _, mut l, _, _) = setup();
    let mut one = l.areas[0].clone();
    let second = one.legs.pop().unwrap();
    one.devices.remove(&second);
    assert!(!writers::eligible(&l, &one));
    one.preset = SmartPreset::Fast;
    assert!(writers::eligible(&l, &one));
    for n in 3..=4 {
        let disk = member(n);
        let id = disk.records_guid.clone();
        l.members.push(disk);
        let area = &mut l.areas[0];
        area.legs.push(id.clone());
        area.devices.insert(
            id.clone(),
            records::Device {
                devid: n as u64,
                uuid: format!("30000000-0000-0000-0000-{n:012x}"),
                bytes: 512 << 20,
            },
        );
        for preset in [SmartPreset::Safe, SmartPreset::SuperSafe, SmartPreset::Fast] {
            let mut a = l.areas[0].clone();
            a.preset = preset;
            assert!(writers::eligible(&l, &a));
            a.devices.get_mut(&id).unwrap().bytes += placement::EXTENT;
            assert!(!writers::eligible(&l, &a));
            a.devices.remove(&id);
            assert!(!writers::eligible(&l, &a));
        }
    }
}

#[test]
fn a_disk_that_is_back_is_not_trusted_over_one_that_is_still_away() {
    let (_dir, _, _, mut layout, _, _) = setup();
    let area = layout.areas[0].fs_uuid.clone();
    let back = layout.members[0].records_guid.clone();
    let away = layout.members[1].records_guid.clone();
    layout.areas[0].legs = vec![back.clone(), away.clone()];
    layout.local.missing = [back.clone(), away.clone()].into();
    let lost = std::collections::BTreeSet::from([away.clone()]);
    assert_eq!(layout.unproven(&area, &lost), vec![away]);
    layout.local.missing.remove(&back);
    assert!(layout.unproven(&area, &lost).is_empty());
}

#[test]
fn disk_retries_leave_the_record_disks_to_a_pending_rebuild() {
    let (_dir, mut s, pool, layout, disks, _files) = setup();
    create(&mut s, &pool, &layout, &disks).unwrap();
    let both = layout.members.iter().map(|m| m.disk.id.clone()).collect();
    s.stop = Some("verify-layout");
    assert_eq!(covered_disks(&s, &both).unwrap().0.len(), 2);
    parity::rebuild::fill_again(
        &s.journal,
        &pool,
        &layout.members[0].records_guid,
        vec![layout.areas[0].fs_uuid.clone()],
        &"a".repeat(64),
        false,
    )
    .unwrap();
    let (covered, only_copy) = covered_disks(&s, &both).unwrap();
    assert!(covered.is_empty());
    assert_eq!(only_copy.into_iter().collect::<BTreeSet<_>>(), both);
}

#[test]
fn recorded_damage_overrides_both_layout_caches_for_disk_retries() {
    let (_dir, mut s, pool, layout, disks, _files) = setup();
    create(&mut s, &pool, &layout, &disks).unwrap();
    let both = layout.members.iter().map(|m| m.disk.id.clone()).collect();
    let check = || covered_disks(&s, &both).unwrap().0.len();
    assert_eq!(check(), 2);
    let lease = acquire_pool_lease(&pool, REPAIR).unwrap();
    assert_eq!(check(), 0);
    drop(lease);
    assert_eq!(check(), 2);
    damage::report(&s.journal, &pool, &layout.areas[0].fs_uuid).unwrap();
    assert_eq!(check(), 0);
    store::evict_cached_layout_snapshot(&pool);
    assert_eq!(check(), 0);
}

#[test]
fn every_home_opened_while_a_disk_is_missing_keeps_its_own_epoch() {
    let (dir, mut s, p, mut l, d, _) = setup();
    let mut second = l.areas[0].clone();
    second.fs_uuid = "20000000-0000-0000-0000-000000000002".into();
    for (i, device) in second.devices.values_mut().enumerate() {
        device.uuid = format!("40000000-0000-0000-0000-{i:012x}");
    }
    l.areas.push(second);
    let base = create(&mut s, &p, &l, &d).unwrap();
    let missing = BTreeSet::from(["a disk that no folder uses".to_owned()]);
    let homes: Vec<_> = l.homes().map(str::to_owned).collect();
    let mut epochs = vec![];
    for home in &homes {
        l.complete(s.local(&p, missing.clone()).unwrap());
        let epoch = nonce().unwrap();
        let head = s
            .persist_epoch_update(&base, &l, |next| {
                next.set_writer_home(home.clone(), epoch.clone())
            })
            .unwrap();
        // The homes that are already open go on under the same revision.
        readiness::advance_writers(&base, &head, &l).unwrap();
        epochs.push(epoch);
    }
    // The next start finds both open, so it verifies them before anyone saves.
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    l.complete(s.local(&p, BTreeSet::new()).unwrap());
    for (home, epoch) in homes.iter().zip(&epochs) {
        assert_eq!(l.writer_epoch_for(home), Some(epoch.as_str()));
    }
    let other = Revision {
        generation: base.generation + 1,
        ..base.clone()
    };
    assert!(readiness::advance_writers(&base, &other, &l).is_err());
}

#[test]
fn discard_requires_an_adjudicated_fast_loss() {
    let (_dir, store, _, mut layout, _, _) = setup();
    let id = layout.areas[0].fs_uuid.clone();
    let params = serde_json::json!({"area":id,"confirm":layout.name,"discard":"Discard Fast data"});
    assert!(discard::plan(&store, "pool", &layout, &params).is_err());
    layout.areas[0].preset = SmartPreset::Fast;
    assert!(discard::plan(&store, "pool", &layout, &params).is_err());
    layout.retired.push(layout.members.pop().unwrap());
    assert!(
        discard::plan(
            &store,
            "pool",
            &layout,
            &serde_json::json!({"area":id,"confirm":layout.name})
        )
        .is_err()
    );
}

#[test]
fn a_lost_folder_takes_only_its_own_ssd_cache_with_it() {
    let (_dir, store, pool, mut layout, _, _) = setup();
    let lost = layout.areas[0].fs_uuid.clone();
    let mut other = layout.areas[0].clone();
    other.fs_uuid = "30000000-0000-0000-0000-000000000002".into();
    let ssd = layout.members[0].records_guid.clone();
    layout.areas[0].preset = SmartPreset::Fast;
    layout.areas[0].legs = vec![layout.members[1].records_guid.clone()];
    layout.retired.push(layout.members.pop().unwrap());
    layout.areas.push(other.clone());
    let cache = |home: &str, uuids: &[(&str, &str)]| {
        let mut c = ssd_tier::tests::sample_record(
            policy::CacheMode::WriteThrough,
            ssd_tier::CacheOwnership::CleanHandoff {
                attachment_generation: 7,
                origin_uuid: home.into(),
            },
        );
        c.home_id = home.replace('-', "");
        c.lv_tag = "tag".into();
        c.cache_members = [ssd.clone()].into();
        c.cache_lv_uuids = uuids
            .iter()
            .map(|(m, u)| ((*m).into(), (*u).into()))
            .collect();
        c
    };
    layout.cache_attachments = vec![cache(&lost, &[]), cache(&other.fs_uuid, &[])];
    let params =
        serde_json::json!({"area":lost,"confirm":layout.name,"discard":"Discard Fast data"});
    assert!(discard::plan(&store, &pool, &layout, &params).is_err());
    layout.cache_attachments[0] = cache(&lost, &[(&ssd, "lv")]);
    discard::plan(&store, &pool, &layout, &params).unwrap();
    let next = discard::without(&layout, &lost);
    assert_eq!(next.areas, [other]);
    assert_eq!(next.cache_attachments, layout.cache_attachments[1..]);
}

#[test]
fn replay_finishes_only_a_durable_decision_and_waits_for_inventory() {
    for cut in ["prepare", "decide", "head", "finish"] {
        let (dir, mut s, p, l, d, _) = setup();
        s.stop = Some(cut);
        assert!(create(&mut s, &p, &l, &d).is_err());
        let before = slot(&d[1], 0);
        assert!(!before.decided);
        drop(s);
        let mut s = Store::fixture(dir.path(), false).unwrap();
        assert_eq!(s.enrolled_pools().unwrap(), std::slice::from_ref(&p));
        if cut == "prepare" {
            assert_eq!(s.assemble(&p, &d).unwrap(), Assembly::Uncommitted);
            let retry = create(&mut s, &p, &l, &d).unwrap();
            assert_ne!(before.revision.txid, retry.txid);
            assert_eq!(retry.generation, 1);
        } else {
            assert_eq!(s.expected_members(&p).unwrap(), l.members);
            assert!(matches!(
                s.assemble(&p, &d[1..]).unwrap(),
                Assembly::NeedsDecision(_)
            ));
            assert!(!slot(&d[1], 0).decided);
            for _ in 0..2 {
                assert_eq!(
                    s.assemble(&p, &d).unwrap(),
                    Assembly::Ready {
                        revision: before.revision.clone(),
                        layout: Box::new(l.clone())
                    }
                );
                assert!(d.iter().all(|m| slot(m, 0).decided));
            }
        }
    }
}

#[test]
fn failed_prepare_preserves_previous_slot_and_retry_uses_new_transaction() {
    use std::os::fd::AsRawFd;
    let (_dir, mut s, p, mut l, mut d, files) = setup();
    let first = create(&mut s, &p, &l, &d).unwrap();
    l.name = "renamed".into();
    let ro = File::open(format!("/proc/self/fd/{}", files[1].as_raw_fd())).unwrap();
    d[1] = RecordDisk::fixture(member(2), ro);
    let update = |s: &mut Store, d: &[RecordDisk]| {
        s.commit(
            &p,
            Some(&first),
            SmartPoolScheduleSet,
            &digest(b"update"),
            &l,
            d,
        )
    };
    assert!(update(&mut s, &d).is_err());
    let aborted = slot(&d[0], 1);
    assert!(!aborted.decided);
    assert!(matches!(s.assemble(&p,&d).unwrap(),Assembly::Ready{revision,..} if revision==first));
    d[1] = RecordDisk::fixture(member(2), files[1].try_clone().unwrap());
    let second = update(&mut s, &d).unwrap();
    assert_ne!(second.txid, aborted.revision.txid);
    assert_eq!(slot(&d[0], 0).revision, first);
    assert_eq!(slot(&d[0], 1).revision, second);
    assert!(update(&mut s, &d).is_err());
    files[0].write_all_at(b"x", (17 << 20) + 4096).unwrap();
    assert!(matches!(
        s.assemble(&p, &d).unwrap(),
        Assembly::NeedsDecision(_)
    ));
}

#[test]
fn duplicate_missing_foreign_and_unrecognized_decisions_never_start() {
    let (_dir, mut s, p, l, mut d, _) = setup();
    let mut r = create(&mut s, &p, &l, &d).unwrap();
    d.push(disk(&member(1)).0);
    assert!(s.assemble(&p, &d).is_err());
    d.pop();
    d.push(disk(&member(3)).0);
    assert!(matches!(
        s.assemble(&p, &d).unwrap(),
        Assembly::NeedsDecision(_)
    ));
    d.pop();
    r.txid = nonce().unwrap();
    d[0].prepare(1, &r, &encode(&l).unwrap()).unwrap();
    assert!(s.assemble(&p, &d).is_err());
    d[0].finish(1, &r).unwrap();
    assert!(s.assemble(&p, &d).is_err());
}
#[test]
fn cannot_resurrect_retired_or_destroyed_members() {
    let (dir, mut s, p, mut l, d, _) = setup();
    let first = create(&mut s, &p, &l, &d).unwrap();
    let original = l.clone();
    l.retired.push(l.members.pop().unwrap());
    let plan = digest(b"fence");
    assert!(
        s.commit(&p, Some(&first), SmartFolderCreate, &plan, &l, &d[..1])
            .is_err()
    );
    let r = s
        .commit(&p, Some(&first), SmartPoolAdjudicate, &plan, &l, &d[..1])
        .unwrap();
    assert!(
        s.commit(&p, Some(&r), SmartPoolDiskAdd, &plan, &original, &d)
            .is_err()
    );
    // A disconnected or returning retiree cannot become a Classic erase
    // target just because the newest decision excludes it.
    assert_eq!(
        s.protected_disks().unwrap(),
        original.members.iter().map(|m| m.disk.id.clone()).collect()
    );
    let inventory = s.disk_inventory().unwrap();
    assert_eq!(inventory.protected, s.protected_disks().unwrap());
    assert!(inventory.released.is_empty());
    assert!(s.tombstone(&first, &plan).is_err());
    s.tombstone(&r, &plan).unwrap();
    let inventory = s.disk_inventory().unwrap();
    assert!(inventory.protected.is_empty());
    assert_eq!(
        inventory.released,
        original
            .members
            .iter()
            .map(|m| m.records_guid.clone())
            .collect()
    );
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    assert_eq!(s.assemble(&p, &d).unwrap(), Assembly::Destroyed);
    assert!(s.expected_members(&p).is_err());
    assert!(
        s.commit(&p, Some(&r), SmartPoolScheduleSet, &plan, &l, &d[..1])
            .is_err()
    );
}
#[test]
fn a_missing_reserve_is_refilled_but_journal_damage_stops_replay() {
    let (dir, mut s, p, l, d, _) = setup();
    std::fs::rename(
        dir.path().join("reserve"),
        dir.path().join("reserve.pending"),
    )
    .unwrap();
    create(&mut s, &p, &l, &d).unwrap();
    assert!(dir.path().join("reserve").is_file());
    let log = dir.path().join(format!("pools/{p}/decisions.log"));
    let file = OpenOptions::new().write(true).open(log).unwrap();
    file.set_len(file.metadata().unwrap().len() - 1).unwrap();
    assert!(s.assemble(&p, &d).is_err());
    assert!(s.assemble("../", &d).is_err());
}
#[test]
fn reset_retires_every_grant_even_after_restart() {
    let (dir, mut s, pool, _, _, _) = setup();
    let pending = backend::rewrite::path(&pool, &nonce().unwrap());
    s.journal.replace(&pending, &true).unwrap();
    let folder = nonce().unwrap();
    let uid = nonce().unwrap();
    let other = nonce().unwrap();
    let g = s.issue(&folder, &uid, "user").unwrap();
    let h = s.issue(&folder, &other, "other").unwrap();
    s.revoke_all_grants().unwrap();
    assert!(!s.journal.exists(&pending).unwrap());
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    let epoch = s.grant_epoch().unwrap();
    s.revoke_all_grants().unwrap();
    assert_eq!(epoch, s.grant_epoch().unwrap());
    assert!(!s.permits(&folder, &g, Some((&uid, "user"))).unwrap());
    assert!(!s.permits(&folder, &h, Some((&other, "other"))).unwrap());
    assert!(s.issue(&folder, &uid, "user").is_err());
}
#[test]
fn grants_require_exact_active_identity_folder_and_unrevoked_epoch() {
    let (dir, mut s, _, _, _, _) = setup();
    let uid = nonce().unwrap();
    let folder = nonce().unwrap();
    let enabled = Some((uid.as_str(), "user"));
    let g = s.issue(&folder, &uid, "user").unwrap();
    assert!(s.permits(&folder, &g, enabled).unwrap());
    assert!(!s.permits(&folder, &g, None).unwrap());
    assert!(
        !s.permits(&folder, &g, Some((&nonce().unwrap(), "user")))
            .unwrap()
    );
    assert!(!s.permits(&folder, &g, Some((&uid, "other"))).unwrap());
    assert!(!s.permits(&nonce().unwrap(), &g, enabled).unwrap());
    let mut future = g.clone();
    future.epoch += 1;
    assert!(!s.permits(&folder, &future, enabled).unwrap());
    s.revoke(&uid, AccountEvent::Disabled).unwrap();
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    assert!(!s.permits(&folder, &g, enabled).unwrap());
    let new = s.issue(&folder, &uid, "user").unwrap();
    assert!(s.permits(&folder, &new, enabled).unwrap());
    assert!(!s.permits(&folder, &g, enabled).unwrap());
    std::fs::remove_file(dir.path().join("accounts/revocations")).unwrap();
    assert!(s.permits(&folder, &new, enabled).is_err());
}
#[test]
fn strict_records_reject_ambiguous_names_duplicate_ids_and_wrong_leg_counts() {
    let (_dir, s, _, mut l, _, _) = setup();
    let check = |l: &Layout| l.validate(s.installation());
    let mut raw = encode(&l).unwrap();
    raw.push(b' ');
    assert!(decode::<Layout>(&raw).is_err());
    l.areas[0].preset = SmartPreset::SuperSafe;
    assert!(check(&l).is_err());
    l.areas[0].preset = SmartPreset::Fast;
    l.areas[0].legs.truncate(1);
    assert!(check(&l).is_err());
    l.areas[0].devices.remove(&l.members[1].records_guid);
    check(&l).unwrap();
    l.members[0].data_guid = l.members[1].records_guid.clone();
    assert!(check(&l).is_err());
    l.members[0] = member(1);
    l.name = "../escape".into();
    assert!(check(&l).is_err());
}

#[test]
fn only_the_immediate_predecessor_may_lag_a_decision() {
    let (dir, mut s, p, mut l, d, _) = setup();
    let head = dir.path().join(format!("pools/{p}/head"));
    let empty = std::fs::read(&head).unwrap();
    let first = create(&mut s, &p, &l, &d).unwrap();
    let prior = std::fs::read(&head).unwrap();
    s.stop = Some("decide");
    l.name = "second".into();
    assert!(
        s.commit(
            &p,
            Some(&first),
            SmartPoolScheduleSet,
            &digest(b"update"),
            &l,
            &d
        )
        .is_err()
    );
    drop(s);
    std::fs::write(&head, empty).unwrap();
    let mut s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.assemble(&p, &d).is_err());
    assert!(!slot(&d[0], 1).decided);
    std::fs::write(&head, &prior).unwrap();
    assert!(matches!(
        s.assemble(&p, &d[..1]).unwrap(),
        Assembly::NeedsDecision(_)
    ));
    assert_eq!(std::fs::read(&head).unwrap(), prior);
    assert!(!slot(&d[0], 1).decided);
    for _ in 0..2 {
        assert!(
            matches!(s.assemble(&p,&d).unwrap(),Assembly::Ready{revision,..} if revision.generation==2)
        );
    }
}

#[test]
fn redirected_pool_and_missing_revocations_block_assembly() {
    let (dir, mut s, p, l, d, _) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let pool = dir.path().join(format!("pools/{p}"));
    let elsewhere = dir.path().join("elsewhere");
    std::fs::rename(&pool, &elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &pool).unwrap();
    assert!(s.assemble(&p, &d).is_err());
    std::fs::remove_file(&pool).unwrap();
    std::fs::rename(&elsewhere, &pool).unwrap();
    std::fs::remove_file(dir.path().join("accounts/revocations")).unwrap();
    assert!(s.assemble(&p, &d).is_err());
}

#[test]
fn oversized_header_with_correct_checksum_is_rejected_before_decode() {
    use sha2::{Digest, Sha256};
    let (_dir, mut s, p, l, d, files) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let mut bytes = [0u8; 4096];
    files[0].read_exact_at(&mut bytes, 1 << 20).unwrap();
    bytes[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    let hash = Sha256::digest(&bytes[..4064]);
    bytes[4064..].copy_from_slice(&hash);
    files[0].write_all_at(&bytes, 1 << 20).unwrap();
    assert!(s.assemble(&p, &d).is_err());
}

#[test]
fn no_corrupt_copy_can_be_ignored_or_overwritten() {
    for index in 0..2 {
        for decided in [false, true] {
            for damage in 1..=7 {
                let (_dir, mut s, p, l, d, f) = setup();
                let r = create(&mut s, &p, &l, &d).unwrap();
                let mut newer = r.clone();
                newer.generation += 1;
                newer.writer_epoch += 1;
                newer.parent = Some(r.digest.clone());
                newer.txid = nonce().unwrap();
                if index == 0 {
                    d[0].prepare(1, &r, &encode(&l).unwrap()).unwrap();
                    d[0].finish(1, &r).unwrap();
                }
                d[0].prepare(index, &newer, &encode(&l).unwrap()).unwrap();
                if decided {
                    d[0].finish(index, &newer).unwrap();
                }
                let offset = [1 << 20, 17 << 20][index];
                if damage & 1 != 0 {
                    f[0].write_all_at(b"x", offset).unwrap();
                }
                if damage & 2 != 0 {
                    f[0].write_all_at(b"x", offset + 4096).unwrap();
                }
                if damage & 4 != 0 {
                    f[0].write_all_at(&[0; 4096], offset).unwrap();
                }
                d[1].prepare(0, &r, &encode(&l).unwrap()).unwrap();
                assert!(!matches!(s.assemble(&p, &d), Ok(Assembly::Ready { .. })));
                assert!(!slot(&d[1], 0).decided);
                d[1].finish(0, &r).unwrap();
                assert!(
                    s.commit(&p, Some(&r), SmartPoolScheduleSet, &digest(b"x"), &l, &d)
                        .is_err()
                );
            }
        }
    }
}

#[test]
fn a_pool_from_a_newer_version_is_named_and_left_alone() {
    let (_dir, mut s, p, l, d, files) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let mut header = serde_json::to_value(slot(&d[1], 0)).unwrap();
    header["revision"]["min_reader"] = (records::VERSION + 1).into();
    header["later"] = true.into();
    let header = serde_json::to_vec(&header).unwrap();
    let mut block = [0; 4096];
    block[..8].copy_from_slice(b"ENZREC03");
    block[8..12].copy_from_slice(&(header.len() as u32).to_le_bytes());
    block[12..12 + header.len()].copy_from_slice(&header);
    let sum = data_encoding::HEXLOWER
        .decode(digest(&block[..4064]).as_bytes())
        .unwrap();
    block[4064..].copy_from_slice(&sum);
    files[1].write_all_at(&block, 1 << 20).unwrap();
    assert_eq!(s.assemble(&p, &d).err().unwrap().0, "pool-newer");
    let mut after = [0; 4096];
    files[1].read_exact_at(&mut after, 1 << 20).unwrap();
    assert_eq!(after, block);
}

#[test]
fn returning_retiree_cannot_hide_a_fork() {
    let (_dir, mut s, p, mut l, d, files) = setup();
    let mut r = create(&mut s, &p, &l, &d).unwrap();
    let bytes = encode(&l).unwrap();
    l.retired.push(l.members.pop().unwrap());
    s.stop = Some("head");
    assert!(
        s.commit(
            &p,
            Some(&r),
            SmartPoolAdjudicate,
            &digest(b"fence"),
            &l,
            &d[..1]
        )
        .is_err()
    );
    r.txid = nonce().unwrap();
    d[1].prepare(1, &r, &bytes).unwrap();
    d[1].finish(1, &r).unwrap();
    for corrupt in [false, true] {
        if corrupt {
            files[1].write_all_at(b"x", (17 << 20) + 4096).unwrap();
        }
        assert!(s.assemble(&p, &d).is_err());
        assert!(!slot(&d[0], 1).decided);
    }
}

#[test]
fn planned_limits_inclusive() {
    let (_dir, s, _, mut l, d, _) = setup();
    l.members = (1..=32).map(member).collect();
    l.validate(s.installation()).unwrap();
    l.members.push(member(33));
    assert!(l.validate(s.installation()).is_err());
    assert_eq!(records::MAX_BODY, 8 << 20);
    let mut h = media::Header {
        revision: Revision {
            pool: nonce().unwrap(),
            installation: s.installation().into(),
            generation: 1,
            writer_epoch: 1,
            grant_epoch: 0,
            txid: nonce().unwrap(),
            parent: None,
            digest: digest(b"x"),
            min_reader: 3,
            min_writer: 3,
        },
        disk: member(1),
        decided: false,
        length: 8 << 20,
    };
    assert_eq!(d[0].body(0, &h).unwrap().len(), 8 << 20);
    h.length += 1;
    assert!(d[0].body(0, &h).is_err());
    assert!(
        d[0].prepare(0, &h.revision, &vec![0; h.length as usize])
            .is_err()
    );
}

#[test]
fn owner_can_supersede_a_decision_after_loss_or_torn_finish_even_across_another_cut() {
    for torn in [false, true] {
        for cut in ["prepare", "decide", "head", "finish"] {
            let (dir, mut s, p, l, d, files) = setup();
            s.stop = Some("decide");
            assert!(create(&mut s, &p, &l, &d).is_err());
            if torn {
                files[1].write_all_at(b"torn", 1 << 20).unwrap();
            }
            let inventory = if torn { &d[..] } else { &d[..1] };
            let survivors = &d[..1];
            let (prior, next) = s.resolution(&p, survivors).unwrap();
            assert!(!slot(&d[0], 0).decided);
            assert!(
                s.commit(
                    &p,
                    Some(&prior),
                    SmartPoolDiskRemove,
                    &digest(b"x"),
                    &next,
                    survivors
                )
                .is_err()
            );
            let mut changed = next.clone();
            changed.name = "other".into();
            assert!(
                s.commit(
                    &p,
                    Some(&prior),
                    SmartPoolAdjudicate,
                    &digest(b"x"),
                    &changed,
                    survivors
                )
                .is_err()
            );
            s.stop = Some(cut);
            let resolve = |s: &mut Store| {
                s.commit(
                    &p,
                    Some(&prior),
                    SmartPoolAdjudicate,
                    &digest(b"owner"),
                    &next,
                    survivors,
                )
            };
            assert!(resolve(&mut s).is_err());
            drop(s);
            let mut s = Store::fixture(dir.path(), false).unwrap();
            if cut == "prepare" {
                assert!(matches!(
                    s.assemble(&p, inventory).unwrap(),
                    Assembly::NeedsDecision(_)
                ));
                assert_eq!(s.resolution(&p, survivors).unwrap().0, prior);
                resolve(&mut s).unwrap();
            }
            assert!(
                matches!(s.assemble(&p,survivors).unwrap(),Assembly::Ready{revision,layout} if revision.generation==2 && *layout==next)
            );
            assert!(resolve(&mut s).is_err());
        }
    }
}

#[test]
fn exact_log_prefixes_cannot_revive_access_or_a_destroyed_pool() {
    for grants in [true, false] {
        let (dir, mut s, p, l, d, _) = setup();
        let uid = nonce().unwrap();
        let folder = nonce().unwrap();
        let grant = s.issue(&folder, &uid, "user").unwrap();
        let r = create(&mut s, &p, &l, &d).unwrap();
        let name = if grants {
            "accounts/revocations".to_string()
        } else {
            format!("pools/{p}/decisions.log")
        };
        let path = dir.path().join(name);
        let prefix = std::fs::read(&path).unwrap();
        s.revoke(&uid, AccountEvent::Deleted).unwrap();
        s.tombstone(&r, &digest(b"destroy")).unwrap();
        drop(s);
        for bytes in [&prefix[..], &[]] {
            std::fs::write(&path, bytes).unwrap();
            let mut s = Store::fixture(dir.path(), false).unwrap();
            if grants {
                assert!(s.permits(&folder, &grant, Some((&uid, "user"))).is_err());
                assert!(s.issue(&folder, &uid, "user").is_err());
            } else {
                assert!(s.assemble(&p, &d).is_err());
                assert!(s.expected_members(&p).is_err());
            }
        }
    }
}

#[test]
fn replay_repairs_a_one_frame_checkpoint_lag_and_closes_orphan_copies() {
    let (dir, mut s, p, l, d, _) = setup();
    let uid = nonce().unwrap();
    let folder = nonce().unwrap();
    let grant = s.issue(&folder, &uid, "user").unwrap();
    let r = create(&mut s, &p, &l, &d).unwrap();
    let copy = dir.path().join("intents").join(&r.txid);
    std::fs::rename(copy.with_extension("closed"), &copy).unwrap();
    let heads = [
        dir.path().join("accounts/revocations.head"),
        dir.path().join(format!("pools/{p}/decisions.log.head")),
    ];
    let stale = heads.each_ref().map(|h| std::fs::read(h).unwrap());
    s.revoke(&uid, AccountEvent::Disabled).unwrap();
    s.tombstone(&r, &digest(b"owner")).unwrap();
    drop(s);
    let latest = heads.each_ref().map(|h| std::fs::read(h).unwrap());
    for (h, bytes) in heads.iter().zip(stale) {
        std::fs::write(h, bytes).unwrap();
    }
    let mut s = Store::fixture(dir.path(), false).unwrap();
    assert!(!s.permits(&folder, &grant, Some((&uid, "user"))).unwrap());
    assert_eq!(s.assemble(&p, &d).unwrap(), Assembly::Destroyed);
    assert_eq!(heads.each_ref().map(|h| std::fs::read(h).unwrap()), latest);
    assert!(copy.with_extension("closed").exists());
    assert!(!copy.exists());
}

#[test]
fn media_refuses_an_older_account_store_even_with_matching_old_checkpoint() {
    let (dir, mut s, p, l, d, _) = setup();
    let path = dir.path().join("accounts/revocations.head");
    let empty = std::fs::read(&path).unwrap();
    s.revoke(&nonce().unwrap(), AccountEvent::Deleted).unwrap();
    create(&mut s, &p, &l, &d).unwrap();
    std::fs::write(path, empty).unwrap();
    std::fs::write(dir.path().join("accounts/revocations"), []).unwrap();
    assert!(s.assemble(&p, &d).is_err());
}

#[derive(Default)]
struct FakeProvider {
    done: Vec<jobs::Step>,
    interrupt: bool,
    ambiguous: bool,
    fail_sync: bool,
    syncs: usize,
}
impl jobs::Provider for FakeProvider {
    fn persist(&mut self, _: &jobs::Job, _: &jobs::Step) -> Result<()> {
        self.syncs += 1;
        require(!self.fail_sync, "injected flush failure")
    }
    fn observe(&mut self, _: &jobs::Job, step: &jobs::Step) -> Result<jobs::Observation> {
        Ok(if self.ambiguous {
            jobs::Observation::Ambiguous
        } else if self.done.contains(step) {
            jobs::Observation::After
        } else {
            jobs::Observation::Before
        })
    }
    fn apply(&mut self, _: &mut Store, _: &jobs::Job, step: &jobs::Step) -> Result<()> {
        self.done.push(step.clone());
        require(!self.interrupt, "cut after side effect")
    }
}

#[test]
fn jobs_fence_until_verified_and_do_not_repeat_completed_steps() {
    let (dir, mut s, p, l, d, _) = setup();
    let r = create(&mut s, &p, &l, &d).unwrap();
    let j = s.schedule_scrub(&r, &l, &digest(b"scrub")).unwrap();
    assert!(matches!(s.assemble(&p, &d).unwrap(), Assembly::Fenced(_)));
    assert!(s.schedule_scrub(&r, &l, &digest(b"scrub")).is_err());
    let mut fake = FakeProvider {
        interrupt: true,
        ..Default::default()
    };
    assert!(s.run_scrub(&j, &mut fake).is_err());
    assert!(!s.scrub_verified(&r).unwrap());
    assert!(s.pending_job(&p).unwrap().is_some());
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    s.run_scrub(&j, &mut fake).unwrap();
    assert_eq!(fake.done, j.steps);
    assert!(s.scrub_verified(&r).unwrap());
    let mut later = r.clone();
    later.generation += 1;
    assert!(!s.scrub_verified(&later).unwrap());
    assert!(matches!(
        s.assemble(&p, &d).unwrap(),
        Assembly::Ready { .. }
    ));
    // Until the pool is marked destroyed, the deletion can only be given up.
    let given_up = s
        .schedule_destroy(&r, &l, &digest(b"destroy"), &l.name)
        .unwrap();
    assert_eq!(s.stopped_action(&given_up).unwrap(), "cancel");
    s.cancel_job(&p, &given_up.id).unwrap();
    let home = super::workloads::alias(&p, &l.areas[0].fs_uuid);
    super::workloads::want(&s.journal, &home, true).unwrap();
    let job = s
        .schedule_destroy(&r, &l, &digest(b"destroy"), &l.name)
        .unwrap();
    assert!(!s.scrub_verified(&r).unwrap());
    fake.done.clear();
    fake.ambiguous = true;
    assert!(s.run_destroy(&job, &mut fake).is_err());
    assert!(fake.done.is_empty());
    assert_eq!(s.assemble(&p, &d).unwrap(), Assembly::Destroyed);
    assert_eq!(s.stopped_action(&job).unwrap(), "resume");
    assert!(s.cancel_job(&p, &job.id).is_err());
    assert!(super::workloads::wanted(&s.journal).unwrap().is_empty());
    fake.ambiguous = false;
    for _ in &job.steps {
        assert!(s.run_destroy(&job, &mut fake).is_err());
        drop(s);
        s = Store::fixture(dir.path(), false).unwrap();
        assert_eq!(s.pending_job(&p).unwrap(), Some(job.clone()));
    }
    s.run_destroy(&job, &mut fake).unwrap();
    assert_eq!(job.steps, fake.done);
    assert!(s.pending_job(&p).unwrap().is_none());
    assert_eq!(s.assemble(&p, &d).unwrap(), Assembly::Destroyed);
}

#[test]
fn record_retirement_verifies_the_full_range_and_preserves_surrounding_bytes() {
    let (_dir, mut s, p, l, d, f) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    f[0].write_all_at(b"x", (33 << 20) - 1).unwrap();
    f[0].write_all_at(b"y", 33 << 20).unwrap();
    assert!(!d[0].slots_clear().unwrap());
    let prior = d[0].fingerprints().unwrap();
    // Torn zeroing of a header with the other seven sectors unchanged.
    f[0].write_all_at(&[0; 512], 1 << 20).unwrap();
    f[0].write_all_at(b"unexpected", 17 << 20).unwrap();
    assert!(d[0].clear_slots(&prior).is_err());
    f[0].write_all_at(&[0; 4096], 17 << 20).unwrap();
    d[0].clear_slots(&prior).unwrap();
    assert!(d[0].slots_clear().unwrap());
    let mut b = [0];
    f[0].read_exact_at(&mut b, 33 << 20).unwrap();
    assert_eq!(b, [b'y']);
    assert!(!d[1].slots_clear().unwrap());
}

#[test]
fn folder_deletion_replays_once_and_restoration_never_resurrects_grants() {
    use serde_json::json;
    for cut in ["prepare", "decide", "finish"] {
        let (dir, mut s, p, mut l, d, _) = setup();
        let id = nonce().unwrap();
        let grant = s.issue(&id, &nonce().unwrap(), "anna").unwrap();
        l.folders.push(Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: id.clone(),
            name: "docs".into(),
            area: l.areas[0].fs_uuid.clone(),
            subvolume_id: 257,
            subvolume_uuid: member(3).data_guid,
            grants: vec![grant],
            retained_until: None,
        });
        let base = create(&mut s, &p, &l, &d).unwrap();
        let mut params = json!({"folder":id,"confirm":"docs","name":"docs"});
        let (op, steps) = folders::steps("smart-folder-delete", &l, &params, 100, None).unwrap();
        let job = s
            .begin_job(&base, &l, op, &digest(b"delete"), steps)
            .unwrap();
        let next = folders::changed(&job, None).unwrap();
        assert_eq!(next.folders[0].retained_until, Some(604900));
        assert!(next.folders[0].grants.is_empty());
        s.execute(&job, &mut FakeProvider::default()).unwrap();
        s.stop = Some(cut);
        assert!(s.finish_folder(&job, &next, &d).is_err());
        drop(s);
        let mut s = Store::fixture(dir.path(), false).unwrap();
        assert!(matches!(s.assemble(&p, &d).unwrap(), Assembly::Fenced(_)));
        s.finish_folder(&job, &next, &d).unwrap();
        assert!(
            matches!(s.assemble(&p,&d).unwrap(),Assembly::Ready{revision,..} if revision.generation==2)
        );
        let mut occupied = next.clone();
        let mut other = l.folders[0].clone();
        other.id = nonce().unwrap();
        other.subvolume_uuid = member(4).data_guid;
        other.subvolume_id = 258;
        occupied.folders.push(other);
        assert!(
            folders::steps(
                "smart-folder-restore-deleted",
                &occupied,
                &params,
                200,
                None
            )
            .is_err()
        );
        params["name"] = json!("recovered");
        let (operation, steps) = folders::steps(
            "smart-folder-restore-deleted",
            &occupied,
            &params,
            200,
            None,
        )
        .unwrap();
        let restored = folders::changed(
            &jobs::Job {
                operation,
                layout: occupied,
                steps,
                ..job
            },
            None,
        )
        .unwrap();
        assert!(
            restored.folders[0].grants.is_empty() && restored.folders[0].retained_until.is_none()
        );
        assert_eq!(restored.folders[0].name, "recovered");
        params["confirm"] = json!("wrong");
        assert!(folders::steps("smart-folder-purge-deleted", &next, &params, 201, None).is_err());
    }
}

#[test]
fn relocation_preserves_the_profile_minimum_and_requires_an_independent_target() {
    let (_dir, _s, _pool, mut l, _d, _f) = setup();
    let mut p = serde_json::json!({"member":l.members[0].records_guid,"confirm":l.members[0].disk.serial,"target":l.members[1].records_guid});
    assert!(topology::plan(&l, &p, "smart-pool-disk-remove").is_err());
    assert!(topology::plan(&l, &p, "smart-pool-disk-replace").is_err());
    l.members.push(member(3));
    p["target"] = serde_json::json!(l.members[2].records_guid);
    let (_, steps) = topology::plan(&l, &p, "smart-pool-disk-replace").unwrap();
    assert!(matches!(
        steps.as_slice(),
        [
            jobs::Step::Reconfigure { .. },
            jobs::Step::Scrub { .. },
            jobs::Step::RetireMember { .. }
        ]
    ));
    l.retired.push(l.members.remove(0));
    l.areas[0].preset = SmartPreset::Fast;
    assert!(topology::plan(&l, &p, "smart-pool-disk-replace").is_err());
}

#[test]
fn only_import_can_leave_a_foreign_leg_for_repair() {
    let (_dir, mut old, p, mut l, d, _files) = setup();
    let uid = nonce().unwrap();
    let id = nonce().unwrap();
    let grant = old.issue(&id, &uid, "anna").unwrap();
    l.folders.push(Folder {
        previous_versions: None,
        snapshots: vec![],
        id: id.clone(),
        name: "docs".into(),
        area: l.areas[0].fs_uuid.clone(),
        subvolume_id: 257,
        subvolume_uuid: "30000000-0000-0000-0000-000000000033".into(),
        grants: vec![grant.clone()],
        retained_until: None,
        retained_from: None,
    });
    let base = create(&mut old, &p, &l, &d).unwrap();
    let survivors = &d[..1];
    let projected = found::project(&l, &l.members[..1]).unwrap();
    assert!(
        old.commit(
            &p,
            Some(&base),
            SmartPoolDiskRemove,
            &digest(b"remove"),
            &projected,
            survivors
        )
        .is_err()
    );
    let dir = tempdir().unwrap();
    let mut local = Store::fixture(dir.path(), true).unwrap();
    local
        .enroll_import(
            &store::Decision {
                revision: base.clone(),
                required: l.members.clone(),
                retired: vec![],
                released: vec![],
            },
            &l.name,
        )
        .unwrap();
    let r = local
        .commit(
            &p,
            None,
            SmartPoolImport,
            &digest(b"import"),
            &projected,
            survivors,
        )
        .unwrap();
    assert_eq!(r.parent.as_ref(), Some(&base.digest));
    assert!(
        matches!(local.assemble(&p, survivors).unwrap(), Assembly::Ready {layout,..} if *layout == projected)
    );
    assert_eq!(adoption::foreign(&d[1], &base, None).unwrap().1, l);
}

#[test]
fn adoption_advances_foreign_history_and_permanently_excludes_prior_grants() {
    let (_dir, mut old, p, mut l, mut d, _files) = setup();
    let uid = nonce().unwrap();
    let id = nonce().unwrap();
    let grant = old.issue(&id, &uid, "anna").unwrap();
    l.folders.push(Folder {
        previous_versions: None,
        snapshots: vec![],
        id: id.clone(),
        name: "docs".into(),
        area: l.areas[0].fs_uuid.clone(),
        subvolume_id: 257,
        subvolume_uuid: "30000000-0000-0000-0000-000000000033".into(),
        grants: vec![grant.clone()],
        retained_until: None,
        retained_from: None,
    });
    let gone = member(3);
    l.members.push(gone.clone());
    d.push(disk(&gone).0);
    let first = create(&mut old, &p, &l, &d).unwrap();
    l.retired.push(l.members.pop().unwrap());
    d.pop();
    let plan = digest(b"remove");
    let base = old
        .commit(&p, Some(&first), SmartPoolDiskRemove, &plan, &l, &d)
        .unwrap();
    let dir = tempdir().unwrap();
    let mut local = Store::fixture(dir.path(), true).unwrap();
    local
        .enroll_import(
            &store::Decision {
                revision: base.clone(),
                required: l.members.clone(),
                retired: l.retired.clone(),
                released: l.released(),
            },
            &l.name,
        )
        .unwrap();
    assert!(
        local
            .commit(&p, None, SmartPoolImport, &digest(b"import"), &l, &d)
            .is_err()
    );
    l.folders[0].grants.clear();
    local.stop = Some("decide");
    assert!(
        local
            .commit(&p, None, SmartPoolImport, &digest(b"import"), &l, &d)
            .is_err()
    );
    drop(local);
    let mut local = Store::fixture(dir.path(), false).unwrap();
    let Assembly::Ready { revision, layout } = local.assemble(&p, &d).unwrap() else {
        panic!("adoption did not recover")
    };
    assert_eq!(revision.generation, base.generation + 1);
    assert_eq!(revision.parent.as_ref(), Some(&base.digest));
    assert!(layout.folders[0].grants.is_empty());
    // Damage that a check found before must not end the import halfway.
    let adopting = format!("pools/{p}/adopting");
    local.journal.replace(&adopting, &Some(&base)).unwrap();
    let mut frozen = layout.clone();
    frozen.parity_sets.push(records::ParitySet {
        home_id: "home".into(),
        md_uuid: "md".into(),
        fs_uuid: "fs".into(),
        data_offset_sectors: 4096,
        chunk_bytes: parity::RAID5_CHUNK_BYTES,
        member_bytes: 1 << 30,
        state: records::ParitySetState::Frozen,
        policy: policy::LayoutPolicy::from_template(policy::PresetTemplate::Safe),
        members: vec![],
        extra_tiers: vec![],
        ready: None,
        marks: None,
    });
    assert!(adoption::unfinished(&local, &p, &frozen).unwrap());
    assert!(!local.permits(&id, &grant, Some((&uid, "anna"))).unwrap());
    assert!(!matches!(old.assemble(&p, &d), Ok(Assembly::Ready { .. })));
    local
        .commit(
            &p,
            Some(&revision),
            SmartPoolScheduleSet,
            &digest(b"next"),
            &layout,
            &d,
        )
        .unwrap();
    // Only the previous server knew whether this disk holds newer files.
    let kept = local.left_before().unwrap();
    assert_eq!(kept.get(&gone.records_guid), Some(&l.name));
    assert!(old.left_before().unwrap().is_empty());
}

#[test]
fn snapshot_records_bind_unique_private_subvolumes_and_require_live_sources() {
    let (_dir, s, _pool, mut l, _, _) = setup();
    let folder = nonce().unwrap();
    let snap = records::Snapshot {
        id: nonce().unwrap(),
        subvolume_id: 258,
        subvolume_uuid: member(4).data_guid,
        created: 42,
        automatic: vec![],
    };
    l.folders.push(Folder {
        id: folder.clone(),
        name: "docs".into(),
        area: l.areas[0].fs_uuid.clone(),
        grants: vec![],
        retained_from: None,
        retained_until: None,
        subvolume_id: 257,
        subvolume_uuid: member(3).data_guid,
        previous_versions: None,
        snapshots: vec![snap.clone()],
    });
    let args = serde_json::json!({"folder":folder,"confirm":"docs"});
    let (op, steps) = folders::steps("smart-folder-snapshot", &l, &args, 50, None).unwrap();
    assert_eq!(op, SmartFolderSnapshot);
    assert!(matches!(
        steps.as_slice(),
        [jobs::Step::Snapshot { created: 50, .. }]
    ));
    l.validate(s.installation()).unwrap();
    let bytes = encode(&l).unwrap();
    assert_eq!(decode::<Layout>(&bytes).unwrap(), l);
    l.folders[0].retained_until = Some(100);
    assert!(folders::steps("smart-folder-snapshot", &l, &args, 51, None).is_err());
    for corrupt in ["alias", "subvolume", "uuid", "count"] {
        let mut bad = l.clone();
        let f = &mut bad.folders[0];
        match corrupt {
            "alias" => f.snapshots[0].id = "../other".into(),
            "subvolume" => f.snapshots[0].subvolume_id = f.subvolume_id,
            "uuid" => f.snapshots[0].subvolume_uuid = f.subvolume_uuid.clone(),
            _ => f.snapshots.resize(257, snap.clone()),
        }
        assert!(bad.validate(s.installation()).is_err(), "{corrupt}");
    }
}

#[test]
fn a_pool_that_could_not_be_created_frees_its_name() {
    let (_dir, s, _, _, _, _) = setup();
    let plan = serde_json::json!({"request":{"name":"new"},"members":[]});
    let made = s.enroll(nonce().unwrap(), &plan, None).unwrap();
    s.check_new_name("new").unwrap_err();
    s.undo_provision(&made).unwrap();
    s.check_new_name("new").unwrap();
    // Once it is complete, only its owner may erase it.
    let made = s.enroll(nonce().unwrap(), &plan, None).unwrap();
    s.journal
        .replace(&format!("pools/{made}/formatted"), &"area")
        .unwrap();
    s.undo_provision(&made).unwrap();
    s.check_new_name("new").unwrap_err();
}

#[test]
fn purge_interruption_does_not_lock_out_owner_after_loss() {
    for cut in ["prepare", "decide", "finish"] {
        let (dir, mut s, p, mut l, d, _) = setup();
        let id = nonce().unwrap();
        l.folders.push(Folder {
            previous_versions: None,
            snapshots: vec![],
            retained_from: None,
            id: id.clone(),
            name: "docs".into(),
            area: l.areas[0].fs_uuid.clone(),
            subvolume_id: 257,
            subvolume_uuid: member(3).data_guid,
            grants: vec![],
            retained_until: Some(100),
        });
        let base = create(&mut s, &p, &l, &d).unwrap();
        let (op, steps) = folders::steps(
            "smart-folder-purge-deleted",
            &l,
            &serde_json::json!({"folder":id,"confirm":"docs"}),
            101,
            None,
        )
        .unwrap();
        // Another folder may be mounted under the deleted one's name.
        assert!(matches!(steps[..], [jobs::Step::RemoveFolder { .. }]));
        let j = s
            .begin_job(&base, &l, op, &digest(b"purge"), steps)
            .unwrap();
        let next = folders::changed(&j, None).unwrap();
        s.execute(&j, &mut FakeProvider::default()).unwrap();
        s.stop = Some(cut);
        assert!(s.finish_folder(&j, &next, &d).is_err());
        drop(s);
        let mut s = Store::fixture(dir.path(), false).unwrap();
        s.cancel_job(&p, &j.id).unwrap();
        assert!(s.pending_job(&p).unwrap().is_none());
        let (r, layout) = s.resolution(&p, &d[..1]).unwrap();
        assert_eq!(layout.folders.is_empty(), cut != "prepare");
        s.commit(
            &p,
            Some(&r),
            enzimos_server_protocol::SmartOperation::SmartPoolAdjudicate,
            &digest(b"keep"),
            &layout,
            &d[..1],
        )
        .unwrap();
    }
}

#[test]
fn survivor_replay_keeps_only_reviewed_targets_and_repeats_barriers() {
    for (operation, preset) in [
        (SmartPoolGrow, SmartPreset::Safe),
        (SmartFolderCreate, SmartPreset::Safe),
        (SmartPoolGrow, SmartPreset::Fast),
    ] {
        let (dir, mut s, p, mut l, d, _) = setup();
        l.areas[0].preset = preset;
        let base = create(&mut s, &p, &l, &d).unwrap();
        let a = &l.areas[0];
        let steps = if operation == SmartPoolGrow {
            a.legs
                .iter()
                .map(|m| jobs::Step::Extend {
                    member: m.clone(),
                    area: a.fs_uuid.clone(),
                    from: a.devices[m].bytes,
                    to: 1 << 30,
                })
                .collect()
        } else {
            vec![jobs::Step::CreateFolder {
                area: a.fs_uuid.clone(),
                folder: nonce().unwrap(),
                name: "docs".into(),
            }]
        };
        let j = s
            .begin_job(&base, &l, operation, &digest(b"approved"), steps)
            .unwrap();
        let mut provider = FakeProvider {
            fail_sync: true,
            ..Default::default()
        };
        assert!(s.execute(&j, &mut provider).is_err());
        let (_, kept) = s.resolution(&p, &d[..1]).unwrap();
        let revision = s
            .commit_layout(
                &p,
                Some(&base),
                SmartPoolAdjudicate,
                &digest(b"survive"),
                &kept,
                &d[..1],
            )
            .unwrap();
        drop(s);
        let mut s = Store::fixture(dir.path(), false).unwrap();
        s.follow_decision(&p).unwrap();
        s.follow_decision(&p).unwrap();
        let retry = s.pending_job(&p).unwrap().unwrap();
        assert_eq!(retry.base, Some(revision));
        assert_eq!(retry.steps, &j.steps[..1]);
        assert_eq!(retry.layout, kept);
        if preset == SmartPreset::Fast {
            s.retire_lost_fast_job(&retry).unwrap();
            drop(s);
            let s = Store::fixture(dir.path(), false).unwrap();
            assert!(s.pending_job(&p).unwrap().is_none());
            assert_eq!(
                s.lost_target(&p, &a.fs_uuid, &a.legs[0]).unwrap(),
                Some(1 << 30)
            );
            assert_eq!(s.lost_target(&p, &a.fs_uuid, &a.legs[1]).unwrap(), None);
            continue;
        }
        assert!(s.retire_lost_fast_job(&retry).is_err());
        provider.fail_sync = false;
        s.execute(&retry, &mut provider).unwrap();
        assert_eq!(provider.syncs, 2);
        assert_eq!(provider.done.len(), 1);
    }
}

#[test]
fn a_folder_that_could_not_be_added_does_not_block_the_pool() {
    let (dir, mut s, p, l, d, _) = setup();
    let base = create(&mut s, &p, &l, &d).unwrap();
    let steps = vec![jobs::Step::CreateFolder {
        area: l.areas[0].fs_uuid.clone(),
        folder: nonce().unwrap(),
        name: "docs".into(),
    }];
    let j = s
        .begin_job(&base, &l, SmartFolderCreate, &digest(b"approved"), steps)
        .unwrap();
    // A disk that stops meanwhile stays in, or the job could never go on.
    assert!(jobs::any_open(&s.journal, &p).unwrap());
    let mut provider = FakeProvider {
        interrupt: true,
        ..Default::default()
    };
    assert!(s.execute(&j, &mut provider).is_err());
    s.discard_job(&j).unwrap();
    assert!(!jobs::any_open(&s.journal, &p).unwrap());
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.pending_job(&p).unwrap().is_none());
}

#[test]
fn an_unfinished_replacement_can_end_with_the_pool_as_it_was() {
    let (dir, mut s, p, l, d, _) = setup();
    let base = create(&mut s, &p, &l, &d).unwrap();
    let steps = vec![
        jobs::Step::Scrub {
            area: l.areas[0].fs_uuid.clone(),
        },
        jobs::Step::RetireMember {
            source: l.members[0].records_guid.clone(),
        },
    ];
    let j = s
        .begin_job(&base, &l, SmartPoolDiskReplace, &digest(b"approved"), steps)
        .unwrap();
    let mut provider = FakeProvider {
        interrupt: true,
        ..Default::default()
    };
    assert!(s.execute(&j, &mut provider).is_err());
    assert!(s.cancel_job(&p, &j.id).is_err());
    s.end_without_change(&j, d).unwrap();
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.pending_job(&p).unwrap().is_none());
    let h = s.history(&p).unwrap();
    assert!(h.settled() && !h.decided_job(&j));
    jobs::verify_layout(h.tip().unwrap(), &l).unwrap();
}

#[test]
fn loss_after_growth_decision_keeps_the_committed_target_through_adjudication() {
    let (dir, mut s, p, l, d, _) = setup();
    let base = create(&mut s, &p, &l, &d).unwrap();
    let a = &l.areas[0];
    let steps = a
        .legs
        .iter()
        .map(|m| jobs::Step::Extend {
            member: m.clone(),
            area: a.fs_uuid.clone(),
            from: a.devices[m].bytes,
            to: 768 << 20,
        })
        .collect();
    let job = s
        .begin_job(&base, &l, SmartPoolGrow, &digest(b"approved"), steps)
        .unwrap();
    s.execute(&job, &mut FakeProvider::default()).unwrap();
    let mut next = l.clone();
    for dev in next.areas[0].devices.values_mut() {
        dev.bytes = 768 << 20;
    }
    let decided = s
        .commit_layout(&p, Some(&base), job.operation, &job.plan_digest, &next, &d)
        .unwrap();
    let (_, kept) = s.resolution(&p, &d[..1]).unwrap();
    s.commit_layout(
        &p,
        Some(&decided),
        SmartPoolAdjudicate,
        &digest(b"keep"),
        &kept,
        &d[..1],
    )
    .unwrap();
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    s.follow_decision(&p).unwrap();
    let pending = s.pending_job(&p).unwrap().unwrap();
    assert_eq!(job, pending);
    let h = s.history(&p).unwrap();
    assert!(h.decided_job(&pending));
    assert!(!h.decided_job(&jobs::Job {
        plan_digest: digest(b"different"),
        ..pending
    }));
}

#[test]
fn active_writer_decision_survives_crash_without_loss_marker() {
    for cut in ["prepare", "decide", "head", "finish", "after-admission"] {
        let (dir, mut s, p, mut l, d, _files) = setup();
        let base = create(&mut s, &p, &l, &d).unwrap();
        let epoch = (nonce().unwrap(), l.areas[0].fs_uuid.clone());
        l.writers_active = Some(epoch.clone());
        s.stop = Some(cut);
        let opened = s.commit(
            &p,
            Some(&base),
            SmartPoolJobControl,
            &digest(b"writers-open"),
            &l,
            &d,
        );
        assert_eq!(opened.is_ok(), cut == "after-admission");
        drop(s);
        let mut restarted = Store::fixture(dir.path(), false).unwrap();
        let Assembly::Ready { layout, revision } = restarted.assemble(&p, &d).unwrap() else {
            panic!("no layout")
        };
        // A prepare alone cannot have admitted I/O. Every decision after
        // that is uncertain, even if the watcher could not persist loss.
        if cut == "prepare" {
            assert_eq!(revision, base);
            assert!(layout.writers_active.is_none());
        } else {
            assert_eq!(layout.writers_active.as_ref(), Some(&epoch));
            for disk in &d {
                let h = slot(disk, 1);
                assert!(h.decided);
                assert_eq!(h.revision, revision);
                let body: Layout = decode(&disk.body(1, &h).unwrap()).unwrap();
                assert_eq!(body, *layout);
            }
        }
    }
}

#[test]
fn replacing_a_folder_grant_set_fences_removed_users_across_rollback() {
    let (dir, mut s, _, _, _, _) = setup();
    let a = nonce().unwrap();
    let b = nonce().unwrap();
    let f = nonce().unwrap();
    let other = nonce().unwrap();
    let first = s.issue(&f, &a, "anna").unwrap();
    let kept = s.issue(&other, &a, "anna").unwrap();
    let users = std::collections::BTreeMap::from([(b.clone(), String::from("ben"))]);
    let second = s
        .replace_grants(&f, &users, &Default::default())
        .unwrap()
        .remove(0);
    drop(s);
    let mut restarted = Store::fixture(dir.path(), false).unwrap();
    assert!(!restarted.permits(&f, &first, Some((&a, "anna"))).unwrap());
    assert!(
        restarted
            .permits(&other, &kept, Some((&a, "anna")))
            .unwrap()
    );
    assert!(restarted.permits(&f, &second, Some((&b, "ben"))).unwrap());
    restarted
        .replace_grants(&f, &Default::default(), &Default::default())
        .unwrap();
    assert!(!restarted.permits(&f, &second, Some((&b, "ben"))).unwrap());
    restarted.revoke(&b, AccountEvent::Deleted).unwrap();
    assert!(
        restarted
            .replace_grants(&f, &users, &Default::default())
            .is_err()
    );
    assert!(
        restarted
            .permits(&other, &kept, Some((&a, "anna")))
            .unwrap()
    );
}

#[test]
fn loss_persists_across_head_advance_and_ack_is_incident_specific() {
    let (dir, mut s, p, l, d, _files) = setup();
    let first = create(&mut s, &p, &l, &d).unwrap();
    let old = nonce().unwrap();
    let path = format!("pools/{p}/loss-epoch");
    let members = vec![l.members[0].records_guid.clone()];
    s.journal.replace(&path, &(&old, &members)).unwrap();
    s.commit(
        &p,
        Some(&first),
        SmartPoolGrow,
        &digest(b"racing grow"),
        &l,
        &d,
    )
    .unwrap();
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.check_loss(&p).is_err());
    s.acknowledge_loss(&p, &old).unwrap();
    s.check_loss(&p).unwrap();
    let new = nonce().unwrap();
    s.journal.replace(&path, &(&new, &members)).unwrap();
    assert!(s.acknowledge_loss(&p, &old).is_err());
    assert!(s.check_loss(&p).is_err());
}

#[test]
fn edit_authority_cannot_survive_downgrade_or_be_inferred_from_a_layout() {
    let (dir, mut s, _, _, _, _) = setup();
    let uid = nonce().unwrap();
    let f = nonce().unwrap();
    let users = std::collections::BTreeMap::from([(uid.clone(), String::from("anna"))]);
    let identity = Some((uid.as_str(), "anna"));
    assert!(
        s.replace_grants(&f, &users, &[nonce().unwrap()].into())
            .is_err()
    );
    let edit = s
        .replace_grants(&f, &users, &[uid.clone()].into())
        .unwrap()
        .remove(0);
    assert_eq!(edit.edit, Some(true));
    assert!(s.permits(&f, &edit, identity).unwrap());
    let mut read = s
        .replace_grants(&f, &users, &Default::default())
        .unwrap()
        .remove(0);
    assert!(
        !serde_json::to_value(&read)
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("edit")
    );
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(!s.permits(&f, &edit, identity).unwrap());
    assert!(s.permits(&f, &read, identity).unwrap());
    read.edit = Some(true);
    assert!(!s.permits(&f, &read, identity).unwrap());
}

#[test]
fn closing_writers_needs_a_decision_and_recovers_both_legs() {
    for cut in ["prepare", "decide", "head", "finish", "after-close"] {
        let (dir, mut s, p, mut l, d, _files) = setup();
        let base = create(&mut s, &p, &l, &d).unwrap();
        let epoch = (nonce().unwrap(), l.areas[0].fs_uuid.clone());
        l.writers_active = Some(epoch.clone());
        let opened = s
            .commit(
                &p,
                Some(&base),
                SmartPoolJobControl,
                &digest(b"writers-open"),
                &l,
                &d,
            )
            .unwrap();
        l.writers_active = None;
        s.stop = Some(cut);
        let closed = s.commit(
            &p,
            Some(&opened),
            SmartPoolJobControl,
            &digest(b"verified-drain"),
            &l,
            &d,
        );
        assert_eq!(closed.is_ok(), cut == "after-close");
        drop(s);
        let mut restarted = Store::fixture(dir.path(), false).unwrap();
        let Assembly::Ready { layout, revision } = restarted.assemble(&p, &d).unwrap() else {
            panic!("missing recovered layout at {cut}")
        };
        let index = if cut == "prepare" {
            assert_eq!(revision, opened);
            assert_eq!(layout.writers_active.as_ref(), Some(&epoch));
            1
        } else {
            assert_eq!(revision.generation, opened.generation + 1);
            assert_eq!(*layout, l);
            0
        };
        for disk in &d {
            let h = slot(disk, index);
            assert!(h.decided);
            assert_eq!(h.revision, revision);
            let body: Layout = decode(&disk.body(index, &h).unwrap()).unwrap();
            assert_eq!(body, *layout);
        }
    }
}

#[test]
fn encrypted_survivors_unlock_without_authorizing_assembly() {
    let (_dir, mut store, pool, mut layout, _, _) = setup();
    for m in &mut layout.members {
        m.luks = Some(crypto::Container::new().unwrap());
    }
    let (disks, _files): (Vec<_>, Vec<_>) = layout.members.iter().map(disk).unzip();
    let head = create(&mut store, &pool, &layout, &disks).unwrap();
    let view = |ds: &[RecordDisk]| crypto::unlock_view(&store, &pool, &layout.members, ds);
    assert!(view(&[]).is_err());
    assert_eq!(view(&disks).unwrap(), (layout.members.clone(), true));
    assert_eq!(
        view(&disks[..1]).unwrap(),
        (layout.members[..1].to_vec(), false)
    );
    store
        .journal
        .replace(
            &format!("pools/{pool}/loss-epoch"),
            &(
                nonce().unwrap(),
                vec![layout.members[1].records_guid.clone()],
            ),
        )
        .unwrap();
    assert_eq!(view(&disks).unwrap(), (layout.members.clone(), false));
    assert_eq!(store.history(&pool).unwrap().tip(), Some(&head));
}

#[test]
fn mixed_size_tiers_use_only_the_reviewed_disks_and_keep_the_reserve() {
    let (_, _, _, mut layout, _, _) = setup();
    layout.members.extend([member(3), member(4)]);
    let ids: Vec<_> = layout
        .members
        .iter()
        .map(|m| m.records_guid.clone())
        .collect();
    layout.areas[0].legs = ids.clone();
    let mut spaces: Vec<_> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let bytes = if i < 2 {
                4_000_000_000_000
            } else {
                8_000_000_000_000
            };
            placement::Space {
                member: id.clone(),
                disk_bytes: bytes,
                free_extents: bytes / placement::EXTENT,
                reserved_extents: 0,
            }
        })
        .collect();
    let safe = SmartPreset::Safe;
    let first = placement::place(safe, &spaces, 7_800_000_000_000).unwrap();
    assert_eq!(first.len(), 4);
    for d in &mut spaces {
        d.free_extents -= first[0].extents;
    }
    let tier = |members: &[String]| {
        provision::place_area(&layout, safe, &spaces, Some(members), 3_800_000_000_000)
    };
    let (tail, striped) = tier(&ids[2..]).unwrap();
    assert!(!striped);
    assert_eq!(tail.len(), 2);
    assert_eq!(tail[0].extents, tail[1].extents);
    assert!(tier(&ids).is_err());
    assert!(tier(&[ids[2].clone(), ids[2].clone()]).is_err());
    assert!(tier(&[ids[2].clone(), member(5).records_guid]).is_err());
    let mut larger = spaces[0].clone();
    larger.disk_bytes = 12_000_000_000_000;
    larger.free_extents = larger.disk_bytes / placement::EXTENT;
    topology::fits(&larger, [first[0].extents * placement::EXTENT].into_iter()).unwrap();
    assert!(placement::available(&larger).unwrap() > first[0].extents * 2);
}

fn shared_folder(s: &mut Store, l: &mut Layout, anna: &str) -> String {
    let id = nonce().unwrap();
    let users = BTreeMap::from([(anna.to_owned(), "anna".to_owned())]);
    let grants = s
        .replace_grants(&id, &users, &BTreeSet::from([anna.to_owned()]))
        .unwrap();
    l.folders.push(Folder {
        previous_versions: None,
        snapshots: vec![],
        retained_from: None,
        id: id.clone(),
        name: "team".into(),
        area: l.areas[0].fs_uuid.clone(),
        subvolume_id: 257,
        subvolume_uuid: "40000000-0000-0000-0000-000000000001".into(),
        grants,
        retained_until: None,
    });
    id
}

#[test]
fn an_interrupted_access_change_is_reverted_after_a_restart() {
    let (dir, mut s, pool, mut l, disks, _files) = setup();
    let (anna, ben) = (nonce().unwrap(), nonce().unwrap());
    let id = shared_folder(&mut s, &mut l, &anna);
    let base = create(&mut s, &pool, &l, &disks).unwrap();
    s.record_access_change(&access::AccessChange::fixture(&pool, &l.folders[0]))
        .unwrap();
    // The account journal advances before the pool records the change.
    s.replace_grants(
        &id,
        &BTreeMap::from([(ben.clone(), "ben".into())]),
        &BTreeSet::new(),
    )
    .unwrap();
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    let grant = &l.folders[0].grants[0];
    assert!(!s.permits(&id, grant, Some((&anna, "anna"))).unwrap());
    let change = s.access_change(&pool).unwrap().expect("pending change");
    assert_eq!(change.shares[&id][&anna], "anna");
    let earlier = change.earlier.unwrap().folder;
    assert!(s.revert_grants(&base, &l, &earlier, &[]).is_err());
    let epoch = s.grant_epoch().unwrap();
    let (_, next) = s.revert_grants(&base, &l, &earlier, &disks).unwrap();
    assert_eq!(s.grant_epoch().unwrap(), epoch);
    assert_eq!(
        s.restored_grants(&earlier).unwrap().unwrap(),
        next.folders[0].grants
    );
    let grant = &next.folders[0].grants[0];
    assert!(s.permits(&id, grant, Some((&anna, "anna"))).unwrap());
}

#[test]
fn an_unmatched_reader_keeps_the_same_identity_across_withdrawal() {
    let (_dir, mut s, _pool, mut layout, _disks, _files) = setup();
    let uid = nonce().unwrap();
    let folder = shared_folder(&mut s, &mut layout, &uid);
    layout.folders[0].grants[0].edit = None;
    let mut params = serde_json::json!({
        "folder":folder, "users":[], "principals":{}, "keepGrants":[uid]
    });
    let (_, accounts) = readiness::validate(&layout, &params).unwrap();
    assert_eq!(accounts.get(&uid).unwrap(), "anna");
    layout.folders[0].grants.clear();
    assert!(readiness::validate(&layout, &params).is_err());
    params.as_object_mut().unwrap().remove("keepGrants");
    params["users"] = serde_json::json!(accounts.values().collect::<Vec<_>>());
    params["principals"] = serde_json::json!(accounts);
    assert_eq!(readiness::validate(&layout, &params).unwrap().1, accounts);
}

#[test]
fn a_parity_folder_counts_as_proven_without_a_disk_only_after_its_check() {
    let (_dir, mut s, p, l, d, _) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let mut next = l.clone();
    next.retired.push(next.members.remove(1));
    let set = |home: &str| records::ParitySet {
        home_id: home.into(),
        md_uuid: "md".into(),
        fs_uuid: "fs".into(),
        data_offset_sectors: 4096,
        chunk_bytes: parity::RAID5_CHUNK_BYTES,
        member_bytes: 1 << 30,
        state: records::ParitySetState::Ready,
        policy: policy::LayoutPolicy::from_template(policy::PresetTemplate::Safe),
        members: l
            .members
            .iter()
            .map(|m| records::ParityMember {
                member_guid: m.records_guid.clone(),
                lv_uuid: String::new(),
                dm_uuid: String::new(),
                provided_data_sectors: 0,
                sector_size: 4096,
                tag_size: 4,
                journal_size: 0,
                verified: true,
                absent: Default::default(),
            })
            .collect(),
        extra_tiers: vec![],
        ready: None,
        marks: None,
    };
    let mut waiting = l.clone();
    waiting.areas.clear();
    waiting.parity_sets.push(set("waiting"));
    waiting
        .local
        .missing
        .insert(l.members[0].records_guid.clone());
    assert!(!absence::waits_for_whole(&waiting, &BTreeSet::new()));
    waiting
        .local
        .missing
        .insert(l.members[1].records_guid.clone());
    assert!(absence::waits_for_whole(&waiting, &BTreeSet::new()));

    next.parity_sets = vec![set("checked"), set("cutoff")];
    for (set, intact) in next.parity_sets.iter().zip([true, false]) {
        parity::session::record_loss(&s.journal, &p, set, intact).unwrap();
    }
    s.note_unproven(&p, &next).unwrap();
    let doubtful = |set| parity::rebuild::may_be_damaged(&s.journal, &p, set).unwrap();
    assert!(!doubtful(&next.parity_sets[0]) && doubtful(&next.parity_sets[1]));
    let keep = parity::rebuild::worth_keeping(&s.journal, &p, &next).unwrap();
    assert_eq!(keep, [&next.retired[0]]);
}

#[test]
fn a_disk_with_good_copies_stays_protected_after_its_list_is_removed() {
    let (_dir, mut s, p, l, d, _) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let mut next = l.clone();
    next.retired.push(next.members.remove(1));
    let path = format!("pools/{p}/repair-findings");
    let found = serde_json::json!({"fs": {
        "damaged": ["docs/a"], "unchecked": [], "unlisted": 0, "unsaved": false,
        "without": [next.retired[0].records_guid],
    }});
    s.journal.replace(&path, &found).unwrap();
    parity::rebuild::forget_findings(&s.journal, &p).unwrap();
    assert!(parity::rebuild::findings(&s.journal, &p).unwrap().is_none());
    let keep = parity::rebuild::worth_keeping(&s.journal, &p, &next).unwrap();
    assert_eq!(keep, [&next.retired[0]]);
}

#[test]
fn a_retired_disk_is_released_once_no_folder_uses_it() {
    let (_dir, _, _, mut layout, _, _) = setup();
    let gone = layout.members.pop().unwrap();
    let kept = layout.members[0].records_guid.clone();
    layout.retired.push(gone.clone());
    layout.areas[0].legs = vec![kept.clone(), gone.records_guid.clone()];
    assert!(layout.released().is_empty());
    layout.areas[0].legs.pop();
    layout.areas[0].devices.remove(&gone.records_guid);
    assert_eq!(layout.released(), vec![gone.records_guid]);
}

#[test]
fn deleted_uid_cannot_get_new_grants_after_rollback_even_if_name_matches() {
    let (dir, mut s, _, _, _, _) = setup();
    let uid = nonce().unwrap();
    let folder = nonce().unwrap();
    let old = s.issue(&folder, &uid, "ben").unwrap();
    s.revoke(&uid, AccountEvent::Deleted).unwrap();
    drop(s);
    let mut s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.issue(&folder, &uid, "ben").is_err());
    assert!(!s.permits(&folder, &old, Some((&uid, "ben"))).unwrap());
    assert!(s.issue(&folder, &nonce().unwrap(), "ben").is_ok());
}

#[test]
fn erased_prefix_does_not_hide_the_tail_of_either_slot() {
    let (d, f) = disk(&member(1));
    for (index, end) in [17 << 20, 33 << 20].into_iter().enumerate() {
        assert!(matches!(d.slot(index).unwrap(), Slot::Empty));
        f.write_all_at(b"x", end - 1).unwrap();
        assert!(matches!(d.slot(index).unwrap(), Slot::Corrupt(None)));
    }
}

#[test]
fn observed_effect_does_not_skip_retry_barriers() {
    let (_dir, mut s, p, l, d, _) = setup();
    let r = create(&mut s, &p, &l, &d).unwrap();
    let j = s.schedule_scrub(&r, &l, &digest(b"test")).unwrap();
    let mut fake = FakeProvider {
        fail_sync: true,
        ..Default::default()
    };
    for _ in 0..2 {
        assert!(s.execute(&j, &mut fake).is_err());
    }
    assert_eq!(fake.done.len(), 1);
    fake.fail_sync = false;
    s.execute(&j, &mut fake).unwrap();
    assert_eq!(fake.syncs, 3);
    assert_eq!(fake.done.len(), 1);
}

#[test]
fn failed_scrub_releases_fence_without_health_credit() {
    let (dir, mut s, p, l, d, _) = setup();
    let r = create(&mut s, &p, &l, &d).unwrap();
    let job = s.schedule_scrub(&r, &l, &digest(b"scrub")).unwrap();
    let mut fake = FakeProvider {
        interrupt: true,
        ..Default::default()
    };
    assert!(s.run_scrub(&job, &mut fake).is_err());
    s.cancel_job(&p, &job.id).unwrap();
    drop(s);
    let s = Store::fixture(dir.path(), false).unwrap();
    assert!(s.pending_job(&p).unwrap().is_none());
    assert!(s.schedule(&p).unwrap()["failedAt"].is_number());
    assert!(!s.scrub_verified(&r).unwrap());
}

#[test]
fn unpublished_stage_and_quarantined_enrollment_never_reserve_names() {
    let (_dir, s, p, _, _, _) = setup();
    let _staged = s.journal.stage(&nonce().unwrap()).unwrap();
    assert_eq!(s.enrolled_pools().unwrap(), std::slice::from_ref(&p));
    s.journal.quarantine(&p).unwrap();
    assert!(s.enrolled_pools().unwrap().is_empty());
    s.check_new_name("pool").unwrap();
}

#[test]
fn a_failed_access_change_returns_the_earlier_people() {
    let (_dir, mut s, pool, mut l, disks, _files) = setup();
    let (anna, ben) = (nonce().unwrap(), nonce().unwrap());
    let id = shared_folder(&mut s, &mut l, &anna);
    let base = create(&mut s, &pool, &l, &disks).unwrap();
    let earlier = l.folders[0].clone();
    l.folders[0].grants = s
        .replace_grants(
            &id,
            &BTreeMap::from([(anna.clone(), "anna".into()), (ben.clone(), "ben".into())]),
            &BTreeSet::from([ben.clone()]),
        )
        .unwrap();
    let ben_grant = l.folders[0].grants.iter().find(|g| g.account_uid == ben);
    let ben_grant = ben_grant.unwrap().clone();
    let changed = s
        .commit(
            &pool,
            Some(&base),
            SmartPoolPrincipalMap,
            &digest(b"change"),
            &l,
            &disks,
        )
        .unwrap();
    let (r, next) = s.revert_grants(&changed, &l, &earlier, &disks).unwrap();
    assert_eq!(s.history(&pool).unwrap().tip(), Some(&r));
    let [grant] = next.folders[0].grants.as_slice() else {
        panic!("unexpected grants")
    };
    assert_eq!(grant.edit, Some(true));
    assert!(s.permits(&id, grant, Some((&anna, "anna"))).unwrap());
    assert!(!s.permits(&id, &ben_grant, Some((&ben, "ben"))).unwrap());
}

#[test]
fn smart_folders_refuse_groups() {
    let (_dir, _store, _pool, mut layout, _disks, _files) = setup();
    let id = nonce().unwrap();
    layout.folders.push(records::Folder {
        previous_versions: None,
        snapshots: vec![],
        retained_from: None,
        id: id.clone(),
        name: "docs".into(),
        area: layout.areas[0].fs_uuid.clone(),
        subvolume_id: 257,
        subvolume_uuid: "40000000-0000-0000-0000-000000000001".into(),
        grants: vec![],
        retained_until: None,
    });
    let mut params = serde_json::json!({
        "folder": id,
        "users": ["anna"],
        "principals": {nonce().unwrap(): "anna"},
    });
    readiness::validate(&layout, &params).unwrap();
    params["groups"] = serde_json::json!([]);
    readiness::validate(&layout, &params).unwrap();
    params["groups"] = serde_json::json!([{"group": "family", "level": "read"}]);
    let error = readiness::validate(&layout, &params).unwrap_err();
    assert!(error.to_string().contains("groups can't be used"));
}

#[test]
fn an_empty_access_decision_supersedes_an_earlier_withdrawal() {
    let (_dir, mut store, _, _, _, _) = setup();
    let folder = nonce().unwrap();
    let clear = |s: &mut Store, id: &str| {
        s.replace_grants(id, &Default::default(), &Default::default())
            .unwrap();
    };
    clear(&mut store, &folder);
    let withdrawn = store.access_revision(&folder).unwrap();
    clear(&mut store, &nonce().unwrap());
    assert_eq!(store.access_revision(&folder).unwrap(), withdrawn);
    clear(&mut store, &folder);
    assert!(store.access_revision(&folder).unwrap() > withdrawn);
}

#[test]
fn replacing_a_disk_keeps_only_the_other_homes_existing_writers() {
    let (_dir, mut store, pool, mut layout, disks, _files) = setup();
    let base = create(&mut store, &pool, &layout, &disks).unwrap();
    let source = layout.members[0].records_guid.clone();
    let target = member(3);
    let moving = layout.areas[0].fs_uuid.clone();
    let mut sibling = layout.areas[0].clone();
    sibling.fs_uuid = "20000000-0000-0000-0000-000000000002".into();
    sibling.legs.remove(0);
    sibling.devices.remove(&source);
    sibling.preset = SmartPreset::Fast;
    let other = sibling.fs_uuid.clone();
    layout.areas.push(sibling);
    layout.members.push(target.clone());
    layout.set_writer_home(other.clone(), nonce().unwrap());
    let params = serde_json::json!({"member":source,"target":target.records_guid,"confirm":layout.members[0].disk.serial});
    let (operation, steps) = topology::plan(&layout, &params, "smart-pool-disk-replace").unwrap();
    let job = jobs::Job {
        id: nonce().unwrap(),
        pool,
        base: Some(base.clone()),
        layout,
        operation,
        plan_digest: digest(b"replace"),
        steps,
    };
    assert_eq!(
        job.moving(),
        std::collections::BTreeSet::from([moving.clone()])
    );
    assert!(job.permits_sibling(Some(&base), &other));
    assert!(!job.permits_sibling(Some(&base), &moving));
    assert!(!job.permits_sibling(None, &other));
}

#[test]
fn an_incomplete_job_log_quarantines_only_its_pool() {
    let (dir, mut s, p, l, d, _) = setup();
    create(&mut s, &p, &l, &d).unwrap();
    let other = s.new_pool().unwrap();
    let (other_disks, _files): (Vec<_>, Vec<_>) = l.members.iter().map(disk).unzip();
    let revision = create(&mut s, &other, &l, &other_disks).unwrap();
    let log = dir.path().join(jobs::path(&p));
    std::fs::write(&log, b"partial").unwrap();
    let result = s.reconstruct_ledger().unwrap();
    assert_eq!(result.quarantined_pools.len(), 1);
    assert!(s.check_pool_admitted(&p).is_err());
    s.check_pool_admitted(&other).unwrap();
    assert_eq!(
        result.ledger.pool_coverage[&other].decision_txid,
        revision.txid
    );
    assert_eq!(std::fs::read(log).unwrap(), b"partial");
}

#[test]
fn disk_reads_keep_leg_order_and_require_every_answer() {
    let (_, _, _, mut layout, _, _) = setup();
    let area = &mut layout.areas[0];
    area.legs = (1..=6).rev().map(|n| member(n).records_guid).collect();
    let read = activation::read_legs(area, |id| Ok(id.clone())).unwrap();
    assert_eq!(read, area.legs);
    for missing in &area.legs {
        assert!(activation::read_legs(area, |id| require(id != missing, "missing")).is_err());
    }
}

#[test]
fn replay_repairs_only_the_interrupted_header_opposite_the_parent() {
    for cut in ["prepare", "partial", "decide"] {
        let (dir, mut s, pool, mut layout, disks, files) = setup();
        let base = create(&mut s, &pool, &layout, &disks).unwrap();
        layout.name = "renamed".into();
        if cut == "partial" {
            let folder = shared_folder(&mut s, &mut layout, &nonce().unwrap());
            let users = (0..64)
                .map(|i| (nonce().unwrap(), format!("user{i}")))
                .collect();
            layout.folders[0].grants = s.replace_grants(&folder, &users, &BTreeSet::new()).unwrap();
            assert!(encode(&layout).unwrap().len() > 4096);
        }
        s.stop = Some(if cut == "partial" { "prepare" } else { cut });
        assert!(
            s.commit(
                &pool,
                Some(&base),
                SmartPoolScheduleSet,
                &digest(b"change"),
                &layout,
                &disks
            )
            .is_err()
        );
        let target = slot(&disks[0], 1).revision.clone();
        let offset = 17 << 20;
        let expected = if cut != "decide" {
            files[1].write_all_at(&[0; 4096], offset).unwrap();
            if cut == "partial" {
                files[1].set_len(offset + 8192).unwrap();
                files[1].set_len(offset + (16 << 20)).unwrap();
            }
            assert!(matches!(
                s.assemble(&pool, &[]).unwrap(),
                Assembly::NeedsDecision(_)
            ));
            base
        } else {
            let mut checksum_sector = [0; 512];
            files[0]
                .read_exact_at(&mut checksum_sector, offset + 3584)
                .unwrap();
            disks[0].finish(1, &target).unwrap();
            files[0]
                .write_all_at(&checksum_sector, offset + 3584)
                .unwrap();
            target
        };
        drop(s);
        let mut s = Store::fixture(dir.path(), false).unwrap();
        for _ in 0..2 {
            assert!(
                matches!(s.assemble(&pool, &disks).unwrap(), Assembly::Ready { revision, .. } if revision == expected)
            );
        }
        let current = if cut == "decide" { offset } else { 1 << 20 };
        files[0].write_all_at(b"x", current).unwrap();
        assert!(matches!(
            s.assemble(&pool, &disks).unwrap(),
            Assembly::NeedsDecision(_)
        ));
    }
}

#[test]
fn replay_recognizes_the_old_checksum_sector_from_a_decided_peer() {
    let (_dir, mut s, pool, mut layout, disks, files) = setup();
    let first = create(&mut s, &pool, &layout, &disks).unwrap();
    let mut checksum = [0; 512];
    let last = (1 << 20) + 3584;
    files[0].read_exact_at(&mut checksum, last).unwrap();
    let plan = digest(b"rename");
    layout.name = "second".into();
    let second = s
        .commit(
            &pool,
            Some(&first),
            SmartPoolScheduleSet,
            &plan,
            &layout,
            &disks,
        )
        .unwrap();
    layout.name = "third".into();
    s.stop = Some("prepare");
    assert!(
        s.commit(
            &pool,
            Some(&second),
            SmartPoolScheduleSet,
            &plan,
            &layout,
            &disks
        )
        .is_err()
    );
    files[0].write_all_at(&checksum, last).unwrap();
    let bytes = encode(&Layout {
        name: "pool".into(),
        ..layout
    })
    .unwrap();
    disks[1].prepare(0, &first, &bytes).unwrap();
    disks[1].finish(0, &first).unwrap();
    assert!(
        matches!(s.assemble(&pool, &disks).unwrap(), Assembly::Ready {revision, ..} if revision == second)
    );
}

#[test]
fn partial_body_keeps_the_decided_layout() {
    for member_index in 0..3 {
        for reused in [false, true] {
            for cut in ["sector", "block", "last", "reset"] {
                let (dir, mut s, pool, mut layout, mut disks, mut files) = setup();
                let third = member(3);
                let (device, file) = disk(&third);
                disks.push(device);
                files.push(file);
                layout.members.push(third);
                let folder = shared_folder(&mut s, &mut layout, &nonce().unwrap());
                let users = (0..160)
                    .map(|i| (nonce().unwrap(), format!("user{i}")))
                    .collect();
                layout.folders[0].grants =
                    s.replace_grants(&folder, &users, &BTreeSet::new()).unwrap();
                let mut base = create(&mut s, &pool, &layout, &disks).unwrap();
                let plan = digest(b"rename");
                if reused {
                    layout.name = "second".into();
                    base = s
                        .commit(
                            &pool,
                            Some(&base),
                            SmartPoolScheduleSet,
                            &plan,
                            &layout,
                            &disks,
                        )
                        .unwrap();
                }
                let offset = if reused { 1 << 20 } else { 17 << 20 };
                let mut before = vec![vec![0; 32768]; 3];
                for (file, bytes) in files.iter().zip(&mut before) {
                    file.read_exact_at(bytes, offset).unwrap();
                }
                let mut next = layout.clone();
                next.name = "changed".into();
                next.folders[0].name = "last".into();
                let body = encode(&next).unwrap();
                assert!((8192..32768 - 4096).contains(&body.len()));
                s.stop = Some("prepare");
                assert!(
                    s.commit(
                        &pool,
                        Some(&base),
                        SmartPoolScheduleSet,
                        &plan,
                        &next,
                        &disks
                    )
                    .is_err()
                );
                let bytes = &mut before[member_index];
                let n = match cut {
                    "sector" => 512,
                    "block" => 4096,
                    _ => (body.len() - 1) / 4096 * 4096,
                };
                bytes[4096..4096 + n].copy_from_slice(&body[..n]);
                if cut == "reset" {
                    bytes[..8192].fill(0);
                }
                for (file, bytes) in files.iter().zip(before).skip(member_index) {
                    file.write_all_at(&bytes, offset).unwrap();
                }
                drop(s);
                let mut s = Store::fixture(dir.path(), false).unwrap();
                let result = s.assemble(&pool, &disks).unwrap();
                assert!(
                    matches!(result, Assembly::Ready {revision, layout: l} if revision == base && *l == layout),
                    "{member_index} {reused} {cut}"
                );
            }
        }
    }
}
