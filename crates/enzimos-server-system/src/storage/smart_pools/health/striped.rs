//! Pair-aware checks for marked Safe areas.
use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Coverage {
    // Minimum surviving copies over every logical stripe and metadata chunk.
    pub(super) copies: usize,
    missing: BTreeSet<[u64; 2]>,
    data_bytes: u64,
    physical: BTreeMap<u64, u64>,
}

pub(super) fn coverage(
    tree: &str,
    sizes: &BTreeMap<u64, u64>,
    present: &BTreeSet<u64>,
) -> Result<Coverage> {
    require(
        (3..=32).contains(&sizes.len()) && present.iter().all(|d| sizes.contains_key(d)),
        "invalid members",
    )?;
    let mut runs = BTreeMap::<u64, Vec<(u64, u64)>>::new();
    let mut logical = Vec::new();
    let mut kinds = BTreeSet::new();
    let mut result = Coverage {
        copies: usize::MAX,
        missing: BTreeSet::new(),
        data_bytes: 0,
        physical: BTreeMap::new(),
    };
    for chunk in read_chunks(tree, true)? {
        let data = chunk.kind == "DATA";
        require(
            chunk.profile == if data { "raid10" } else { "raid1c3" },
            "unexpected profile",
        )?;
        kinds.insert(chunk.kind.clone());
        logical.push((
            chunk.logical,
            chunk
                .logical
                .checked_add(chunk.length)
                .ok_or_else(|| invalid("chunk overflow"))?,
        ));
        let bytes = if data {
            result.data_bytes = result
                .data_bytes
                .checked_add(chunk.length)
                .ok_or_else(|| invalid("capacity overflow"))?;
            chunk.physical_length()
        } else {
            chunk.length
        };
        // The pair order belongs to this chunk, not to the pool inventory.
        for group in chunk.stripes.chunks(if data { 2 } else { 3 }) {
            let count = group.iter().filter(|(id, _)| present.contains(id)).count();
            result.copies = result.copies.min(count);
            if data && count == 0 {
                let mut pair = [group[0].0, group[1].0];
                pair.sort_unstable();
                result.missing.insert(pair);
            }
            for &(id, start) in group {
                let end = start
                    .checked_add(bytes)
                    .ok_or_else(|| invalid("stripe overflow"))?;
                require(
                    start >= 1 << 20 && sizes.get(&id).is_some_and(|&n| n >= end),
                    "stripe outside member",
                )?;
                runs.entry(id).or_default().push((start, end));
                let used = result.physical.entry(id).or_default();
                *used = used
                    .checked_add(bytes)
                    .ok_or_else(|| invalid("allocation overflow"))?;
            }
        }
    }
    require(kinds.len() == 3, "incomplete inventory")?;
    for spans in runs.values_mut().chain(std::iter::once(&mut logical)) {
        spans.sort_unstable();
        require(
            spans.windows(2).all(|p| p[0].1 <= p[1].0),
            "overlapping stripes",
        )?;
    }
    Ok(result)
}

/// Only report specific pairs after validating the entire tree. The same
/// two disks can be partners in one chunk and unrelated in the next.
pub(in super::super) fn missing_pairs(
    layout: &super::super::Layout,
    a: &Area,
    tree: &str,
    present: &BTreeSet<String>,
) -> Result<Vec<String>> {
    require(a.striped(), "ordinary area")?;
    a.validate_striped()?;
    let devices: BTreeMap<_, _> = a
        .devices
        .iter()
        .map(|(m, d)| (d.devid, m.as_str()))
        .collect();
    let live = devices
        .iter()
        .filter_map(|(&id, m)| present.contains(*m).then_some(id))
        .collect();
    let sizes = a.devices.values().map(|d| (d.devid, d.bytes)).collect();
    Ok(coverage(tree, &sizes, &live)?
        .missing
        .into_iter()
        .map(|pair| layout.disk_names(pair.into_iter().map(|d| devices[&d])))
        .collect())
}

pub(super) fn evacuate(a: &Area, old: u64, tree: &str, reserve: u64) -> Result<()> {
    use std::collections::BinaryHeap;

    let mut used: BTreeMap<_, _> = a
        .devices
        .values()
        .map(|d| (d.devid, vec![(0, 1 << 20), (d.bytes, d.bytes)]))
        .collect();
    require(
        used.len() == 4 && used.contains_key(&old),
        "invalid members",
    )?;
    let mut incoming = vec![(reserve, 3)];
    for c in complete_chunks(tree, true)? {
        let data = c.kind == "DATA";
        require(
            c.profile == if data { "raid10" } else { "raid1c3" },
            "unexpected profile",
        )?;
        let bytes = c.physical_length();
        if c.stripes.iter().any(|&(id, _)| id == old) {
            // With three disks each old data pair needs a separate narrow mirror.
            let copies = if data { 2 } else { 3 };
            incoming.extend(std::iter::repeat_n(
                (bytes, copies),
                c.stripes.len() / copies,
            ));
        }
        for (id, start) in c.stripes {
            let end = start
                .checked_add(bytes)
                .ok_or_else(|| invalid("stripe overflow"))?;
            used.get_mut(&id)
                .ok_or_else(|| invalid("unknown stripe"))?
                .push((start, end));
        }
    }
    let mut free = Vec::new();
    for (id, mut spans) in used {
        spans.sort_unstable();
        let mut runs = BinaryHeap::new();
        for pair in spans.windows(2) {
            runs.push(
                pair[1]
                    .0
                    .checked_sub(pair[0].1)
                    .ok_or_else(|| invalid("overlapping stripes"))?,
            );
        }
        if id != old {
            free.push(runs);
        }
    }
    incoming.sort_unstable();
    for (bytes, copies) in incoming.into_iter().rev() {
        free.sort_unstable_by_key(|runs| std::cmp::Reverse(runs.peek().copied()));
        for runs in &mut free[..copies] {
            let left = runs
                .pop()
                .and_then(|n| n.checked_sub(bytes))
                .ok_or_else(|| invalid("insufficient evacuation capacity including metadata"))?;
            runs.push(left);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture(order: [u64; 4]) -> String {
        let mut tree = String::new();
        for (i, kind) in ["DATA|RAID10", "METADATA|RAID1C3", "SYSTEM|RAID1C3"]
            .iter()
            .enumerate()
        {
            let (n, sub) = if i == 0 { (4, 2) } else { (3, 1) };
            let off = (i + 1) << 20;
            tree += &format!(
                "key (FIRST_CHUNK_TREE CHUNK_ITEM {off})\nlength 1048576 owner 2 stripe_len 65536 type {kind}\nnum_stripes {n} sub_stripes {sub}\n"
            );
            for (j, id) in order[..n].iter().enumerate() {
                tree += &format!("stripe {j} devid {id} offset {off}\n");
            }
        }
        tree
    }

    #[test]
    fn wide_chunks_cover_each_pair_even_when_one_member_sits_out() {
        for n in 3..=32u64 {
            let width = n - n % 2;
            let sizes = (1..=n).map(|id| (id, 128 << 20)).collect();
            let mut tree = fixture([1, 2, 3, 4]);
            tree = tree[tree
                .find("key (FIRST_CHUNK_TREE CHUNK_ITEM 2097152)")
                .unwrap()..]
                .to_string();
            for offset in [4u64 << 20, 32 << 20] {
                let length = width / 2 * (1 << 20);
                tree += &format!(
                    "key (FIRST_CHUNK_TREE CHUNK_ITEM {offset})\nlength {length} owner 2 stripe_len 65536 type DATA|RAID10\nnum_stripes {width} sub_stripes 2\n"
                );
                for j in 0..width {
                    let id = (j + u64::from(offset > 4 << 20)) % n + 1;
                    tree += &format!("stripe {j} devid {id} offset {offset}\n");
                }
            }
            for lost in 1..=n {
                let live = (1..=n).filter(|&id| id != lost).collect();
                let c = coverage(&tree, &sizes, &live).unwrap();
                assert_eq!(c.copies, 1);
                assert_eq!(c.data_bytes, width << 20);
                assert_eq!(c.physical.values().sum::<u64>(), (2 * width + 6) << 20);
            }
            let live = (3..=n).collect();
            assert!(
                coverage(&tree, &sizes, &live)
                    .unwrap()
                    .missing
                    .contains(&[1, 2])
            );
        }
    }

    #[test]
    fn pairs_follow_each_chunk_and_charge_half_its_length() {
        let sizes = BTreeMap::from([(1, 4 << 20), (2, 4 << 20), (3, 4 << 20), (4, 4 << 20)]);
        for order in [[1, 2, 3, 4], [4, 2, 1, 3], [3, 2, 4, 1]] {
            let tree = fixture(order);
            assert!(parse(&tree).is_err());
            for mask in 0..16 {
                let live = (1..=4).filter(|d| mask & (1 << (d - 1)) != 0).collect();
                let c = coverage(&tree, &sizes, &live).unwrap();
                let expected =
                    |a, b| usize::from(live.contains(&a)) + usize::from(live.contains(&b));
                assert_eq!(
                    c.copies,
                    expected(order[0], order[1]).min(expected(order[2], order[3]))
                );
                let expected_pairs = order
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .filter(|pair| expected(pair[0], pair[1]) == 0)
                    .map(|pair| [pair[0].min(pair[1]), pair[0].max(pair[1])])
                    .collect::<BTreeSet<_>>();
                assert_eq!(c.missing, expected_pairs);
                assert_eq!(c.data_bytes, 1 << 20);
                assert_eq!(c.physical[&order[3]], 1 << 19);
                assert_eq!(c.physical.values().sum::<u64>(), 8 << 20);
            }
        }
    }

    #[test]
    fn reject_ambiguous_geometry() {
        let sizes = BTreeMap::from([(1, 4 << 20), (2, 4 << 20), (3, 4 << 20), (4, 4 << 20)]);
        let t = fixture([1, 2, 3, 4]);
        for bad in [
            fixture([1, 2, 2, 4]),
            t.replace("sub_stripes 2", "sub_stripes 1"),
            t.replace("sub_stripes 2", ""),
            t.replace("stripe_len 65536", "stripe_len 32768"),
            t.replace("offset 2097152", "offset 1048576"),
            t.replace("length 1048576", "length 1048577"),
            t.replace("devid 4", "devid 5"),
            t.replace("offset 3145728", "offset 4194304"),
            t.replace("DATA|RAID10", "DATA|RAID0"),
        ] {
            assert!(coverage(&bad, &sizes, &BTreeSet::new()).is_err());
        }
    }

    // A skipped release must never block OS installation. Only an explicit
    // request for a new striped area depends on the rollback inventory.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Support {
        Legacy,
        Manage,
        Create,
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Action {
        InstallUpdate,
        OpenStriped,
        CreateStriped,
    }

    fn allowed(running: Support, restore: Option<Support>, action: Action) -> bool {
        match action {
            Action::InstallUpdate => true,
            Action::OpenStriped => running != Support::Legacy,
            // Missing or unverifiable restore information must fail closed.
            Action::CreateStriped => {
                running == Support::Create
                    && matches!(restore, Some(Support::Manage | Support::Create))
            }
        }
    }

    #[test]
    fn a_skipped_reader_release_delays_creation_only() {
        use Action::*;
        use Support::*;
        for running in [Legacy, Manage, Create] {
            for restore in [None, Some(Legacy), Some(Manage), Some(Create)] {
                assert!(allowed(running, restore, InstallUpdate));
                assert_eq!(allowed(running, restore, OpenStriped), running != Legacy);
                assert_eq!(
                    allowed(running, restore, CreateStriped),
                    matches!(
                        (running, restore),
                        (Create, Some(Manage)) | (Create, Some(Create))
                    )
                );
            }
        }
    }

    #[test]
    #[ignore = "requires a four-device 32 GiB per member lab dump"]
    fn inspect_disposable_tree() {
        let path = std::env::var("STRIPED_TREE").unwrap();
        let tree = std::fs::read_to_string(path).unwrap();
        assert!(parse(&tree).is_err());
        let sizes = (1..=4).map(|id| (id, 32 << 30)).collect();
        let all = (1..=4).collect();
        let c = coverage(&tree, &sizes, &all).unwrap();
        assert_eq!(c.copies, 2);
        assert!(c.data_bytes >= 4 << 30);
        println!("{c:?}");
    }

    fn marked() -> Area {
        let mut area = crate::storage::smart_pools::tests::setup()
            .3
            .areas
            .remove(0);
        area.legs = (1..=4).map(|id| format!("member{id}")).collect();
        area.devices = area
            .legs
            .iter()
            .enumerate()
            .map(|(i, m)| {
                (
                    m.clone(),
                    crate::storage::smart_pools::records::Device {
                        devid: i as u64 + 1,
                        uuid: format!("30000000-0000-0000-0000-{i:012x}"),
                        bytes: 8 << 30,
                    },
                )
            })
            .collect();
        area.striped = Some(serde_json::from_str(r#"{"min_reader":5}"#).unwrap());
        area
    }
    #[test]
    fn offline_is_neither_a_read_proof_nor_a_discard_authorization() {
        let mut layout = crate::storage::smart_pools::tests::setup().3;
        let area = marked();
        layout.areas = vec![area.clone()];
        layout.folders.clear();
        for m in layout.members.iter().take(2) {
            let mut retired = m.clone();
            retired.records_guid = area.legs[layout.retired.len()].clone();
            layout.retired.push(retired);
        }
        assert_eq!(layout.retired.len(), 2);
        assert!(!layout.home_readable(&area.fs_uuid, |m| layout.lost(m)));
        assert!(!layout.home_given_up(&area.fs_uuid));
        assert!(!super::super::super::discard::is_lost(&layout, &area));
    }

    #[test]
    fn marked_areas_need_every_pair_in_every_chunk() {
        let mut area = marked();
        let devices = area
            .devices
            .iter()
            .map(|(m, d)| (d.devid, m.clone()))
            .collect();
        let tree = fixture([1, 2, 3, 4]);
        let check = |ids: &[usize], tree: &str| {
            let present = ids.iter().map(|i| format!("member{i}")).collect();
            assess(&area, tree, &devices, &present, true)
        };
        let all = check(&[1, 2, 3, 4], &tree);
        assert!(all.writable && all.readable && all.redundancy == 1);
        for keep in [&[1, 3][..], &[1, 4], &[2, 3], &[2, 4], &[1, 2, 3]] {
            let a = check(keep, &tree);
            assert!(a.readable && a.writable == (keep.len() == 3) && a.redundancy == 0);
        }
        assert!(!check(&[1, 2], &tree).readable);
        assert!(!check(&[3, 4], &tree).readable);
        let other = fixture([1, 3, 2, 4])
            .split("key (FIRST_CHUNK_TREE CHUNK_ITEM 2097152)")
            .next()
            .unwrap()
            .replace("1048576)", "4194304)")
            .replace("offset 1048576", "offset 4194304");
        assert!(!check(&[1, 3], &(tree.clone() + &other)).readable);
        assert_eq!(
            check(
                &[1, 2, 3, 4],
                &tree.replace("sub_stripes 2", "sub_stripes 1")
            )
            .salvage,
            Salvage::Unknown
        );
        area.striped = None;
        assert!(
            !assess(
                &area,
                &tree,
                &devices,
                &area.legs.iter().cloned().collect(),
                true
            )
            .readable
        );
    }
    #[test]
    fn full_width_requires_room_on_the_smallest_member() {
        let a = marked();
        let tree = fixture([1, 2, 3, 4]);
        let mut space = LiveSpace {
            device_bytes: (1..=4).map(|id| (id, 8 << 30)).collect(),
            free_data: 0,
            free_metadata: 1 << 30,
            global_reserve: 0,
            statfs_available: 16 << 30,
            uncommitted: 0,
        };
        let free = striped_free(&a, &tree, 4, &space).unwrap();
        assert!(free > 5 << 30 && free < 8 << 30);
        assert_eq!(striped_free(&a, &tree, 2, &space), Some(0));
        space.global_reserve = 1 << 30;
        assert_eq!(striped_free(&a, &tree, 3, &space), Some(free - (1 << 30)));
        space.global_reserve = 0;
        space.statfs_available = 128 << 20;
        assert_eq!(striped_free(&a, &tree, 4, &space), Some(128 << 20));
        space.statfs_available = 16 << 30;
        let tail = common_tail(&a, &tree, &space.device_bytes).unwrap();
        assert_eq!(tail, (8 << 30) - (65 << 20));
        assert_eq!(estimate(&a, &tree, &space), Some(tail - (8 << 20)));
        space.statfs_available = 1024;
        assert_eq!(estimate(&a, &tree, &space), Some(1024));
        space.device_bytes.insert(4, 7 << 30);
        assert!(estimate(&a, &tree, &space).is_none());
    }
    #[test]
    fn old_records_stay_canonical_and_new_ones_announce_the_floor() {
        use crate::storage::smart_pools::records;
        let mut a = marked();
        let raw = records::encode(&a).unwrap();
        assert!(records::is_newer(&raw));
        assert_eq!(records::decode::<Area>(&raw).unwrap(), a);
        a.striped = Some(serde_json::from_str(r#"{"min_reader":4}"#).unwrap());
        assert!(a.validate_striped().is_err());
        a.striped = None;
        let old = records::encode(&a).unwrap();
        assert!(!records::is_newer(&old));
        assert!(!String::from_utf8(old.clone()).unwrap().contains("striped"));
        assert_eq!(
            records::encode(&records::decode::<Area>(&old).unwrap()).unwrap(),
            old
        );
    }

    #[test]
    fn removal_fits_narrow_pairs_but_cannot_join_separate_runs() {
        let mut a = marked();
        for d in a.devices.values_mut() {
            d.bytes = 100 << 30;
        }
        let tree = fixture([1, 2, 3, 4]);
        let (data, rest) = tree
            .split_once("key (FIRST_CHUNK_TREE CHUNK_ITEM 2097152)")
            .unwrap();
        let map = |spacing: u64| {
            let mut map = format!("key (FIRST_CHUNK_TREE CHUNK_ITEM 2097152){rest}");
            for i in 0..40u64 {
                map += &data
                    .replace("1048576)", &format!("{})", (4 + 2 * i) << 30))
                    .replace("length 1048576", "length 2147483648")
                    .replace(
                        "offset 1048576",
                        &format!("offset {}", (1 << 30) + i * spacing),
                    );
            }
            map
        };
        assert!(evacuation(&a, "member4", &map(1 << 30)).is_ok());
        assert!(evacuation(&a, "member4", &map(5 << 29)).is_err());
    }

    #[test]
    fn narrow_stripes_on_four_and_three_members_use_full_length() {
        let narrow = fixture([1, 2, 3, 4])
            .replacen("num_stripes 4", "num_stripes 2", 1)
            .replace("stripe 2 devid 3 offset 1048576\n", "")
            .replace("stripe 3 devid 4 offset 1048576\n", "");
        for n in [3, 4] {
            let sizes = (1..=n).map(|id| (id, 8 << 30)).collect();
            let healthy = coverage(&narrow, &sizes, &(1..=n).collect()).unwrap();
            assert_eq!(healthy.physical[&1], 3 << 20);
            assert_eq!(healthy.physical[&3], 2 << 20);
            assert_eq!(coverage(&narrow, &sizes, &[1, 3].into()).unwrap().copies, 1);
            assert_eq!(coverage(&narrow, &sizes, &[3].into()).unwrap().copies, 0);
        }
        let a = marked();
        assert!(evacuation(&a, "member4", &fixture([1, 2, 3, 4])).is_ok());
        assert!(
            coverage(
                &narrow.replace("offset 2097152", "offset 1835008"),
                &(1..=4).map(|id| (id, 8 << 30)).collect(),
                &[1, 2, 3, 4].into()
            )
            .is_err()
        );
    }
}
