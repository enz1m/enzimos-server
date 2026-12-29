//! How full a Smart Pool is for files: for each protection its folders use,
//! what they hold and what still fits, as the capacity page counts it.

use super::{Layout, Result, Revision, placement, provision, store};
use enzimos_server_protocol::SmartPreset;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// A failed measurement is tried again after this many seconds.
const RETRY: i64 = 600;

fn spaces(layout: &Layout, free: &BTreeMap<String, u64>) -> Option<Vec<placement::Space>> {
    let members = layout.members.iter();
    members
        .map(|m| {
            Some(placement::Space {
                member: m.records_guid.clone(),
                disk_bytes: m.disk.size_bytes,
                free_extents: *free.get(&m.records_guid)?,
                reserved_extents: 0,
            })
        })
        .collect()
}

/// What each preset could still take from the disks. The disks are asked once
/// for each layout, because asking can wake them.
pub(super) fn unallocated(
    pool: &str,
    layout: &Layout,
    revision: &Revision,
) -> BTreeMap<SmartPreset, u64> {
    let now = crate::storage::now();
    let (digest, generation) = (&revision.digest, revision.generation);
    let mut free = store::get_cached_free_extents(pool, digest, generation);
    if free.is_empty()
        && layout.local.missing.is_empty()
        && !super::pool_busy(pool)
        && store::may_measure(pool, digest, now, RETRY)
    {
        let measured: Result<BTreeMap<_, _>> = (layout.members.iter())
            .map(|m| Ok((m.records_guid.clone(), provision::report(pool, m)?.1)))
            .collect();
        match measured {
            Ok(measured) => {
                store::cache_free_extents(pool, digest, generation, now, measured.clone());
                free = measured;
            }
            Err(e) => tracing::warn!(pool, %e, "free space on the disks is not known"),
        }
    }
    let Some(spaces) = spaces(layout, &free) else {
        return BTreeMap::new();
    };
    [SmartPreset::Safe, SmartPreset::SuperSafe, SmartPreset::Fast]
        .into_iter()
        .filter_map(|preset| {
            let (capacity, _) = placement::capacity(preset, &spaces, None).ok()?;
            Some((preset, capacity.allocatable_bytes))
        })
        .collect()
}

/// The protection of an area, named as in the dashboard, and the preset whose
/// folders grow into the unallocated space.
fn protection(inventory: &Value, area: &str) -> Option<(&'static str, Option<SmartPreset>)> {
    let find = |list: &str, key: &str| {
        let mut entries = inventory[list].as_array().into_iter().flatten();
        entries.find(|entry| entry[key] == area)
    };
    if find("fastMirrors", "fsUuid").is_some() {
        return Some(("mirror", None));
    }
    if let Some(set) = find("paritySets", "fs_uuid") {
        let double = set["policy"]["recipe"]["p"] == 2;
        return Some((if double { "parityDouble" } else { "parity" }, None));
    }
    let binding = find("bindings", "fs_uuid")?;
    Some(match binding["preset"].as_str()? {
        "safe" => ("safe", Some(SmartPreset::Safe)),
        "superSafe" => ("superSafe", Some(SmartPreset::SuperSafe)),
        "fast" if binding["legs"].as_array()?.len() == 1 => ("unsafe", None),
        "fast" => ("fast", Some(SmartPreset::Fast)),
        _ => return None,
    })
}

/// One entry for each protection in use. `freeBytes` and `usedPercent` are
/// null when the server can't tell.
pub(super) fn protections(
    inventory: &Value,
    unallocated: &BTreeMap<SmartPreset, u64>,
) -> Vec<Value> {
    let lists = |key: &str| inventory[key].as_array().into_iter().flatten();
    let mut areas = BTreeMap::<_, BTreeSet<&str>>::new();
    for folder in lists("folders").filter(|f| f["retainedUntil"].is_null()) {
        if let Some(area) = folder["area"].as_str()
            && let Some((name, preset)) = protection(inventory, area)
        {
            areas.entry((name, preset)).or_default().insert(area);
        }
    }
    let sum = |areas: &BTreeSet<&str>, key: &str| {
        let bytes = areas.iter().map(|area| {
            let shut = lists("degradedHomes").any(|home| home == area);
            let space = &inventory["spaceByArea"][area];
            let estimate = space["estimateBytes"]
                .as_u64()
                .filter(|_| key == "freeBytes");
            let bytes = estimate.or(space[key].as_u64())?;
            // A striped area reports 0 when its free space is unknown.
            let striped = lists("bindings").any(|b| b["fs_uuid"] == *area && b["striped"] == true);
            (!shut && (key != "freeBytes" || bytes > 0 || estimate.is_some() || !striped))
                .then_some(bytes)
        });
        bytes.sum::<Option<u64>>()
    };
    areas
        .into_iter()
        .map(|((name, preset), areas)| {
            let used = sum(&areas, "usedBytes");
            let more = preset.map_or(Some(0), |preset| unallocated.get(&preset).copied());
            let free = sum(&areas, "freeBytes")
                .zip(more)
                .map(|(free, more)| free.saturating_add(more));
            let percent = used.zip(free).and_then(|(used, free)| {
                let all = u128::from(used) + u128::from(free);
                (u128::from(used) * 100).checked_div(all)
            });
            json!({"protection": name, "areas": areas, "usedBytes": used, "freeBytes": free, "usedPercent": percent})
        })
        .collect()
}

/// The fullest of them. None while one is unknown, unless another is already
/// short of space: then that one is what matters.
pub(super) fn fullest(protections: &[Value]) -> Option<Value> {
    let known = protections.iter().filter(|p| !p["usedPercent"].is_null());
    let all = known.clone().count() == protections.len();
    let part = |p: &&Value| {
        let used = u128::from(p["usedBytes"].as_u64().unwrap_or(0));
        used * 10_000 / (used + u128::from(p["freeBytes"].as_u64().unwrap_or(0))).max(1)
    };
    let fullest = known.max_by_key(part)?;
    let low = u128::from(enzimos_server_protocol::POOL_LOW_SPACE) * 100;
    let (used, free) = (
        fullest["usedBytes"].as_u64()?,
        fullest["freeBytes"].as_u64()?,
    );
    (all || part(&fullest) >= low).then(|| {
        json!({"protection": fullest["protection"], "usedBytes": used, "sizeBytes": used + free})
    })
}

#[test]
fn each_protection_counts_only_the_space_its_files_can_use() {
    let mut inventory = json!({
        "folders": [{"area": "s"}, {"area": "p"}, {"area": "gone", "retainedUntil": 5}],
        "bindings": [{"fs_uuid": "s", "preset": "safe", "legs": ["1", "2"], "striped": false},
            {"fs_uuid": "gone", "preset": "fast", "legs": ["1"], "striped": false}],
        "paritySets": [{"fs_uuid": "p", "policy": {"recipe": {"p": 1}}}],
        "spaceByArea": {"s": {"usedBytes": 900, "freeBytes": 40},
            "p": {"usedBytes": 30, "freeBytes": 70}},
    });
    let show = |inventory: &Value, unallocated: &BTreeMap<_, _>| {
        let list = protections(inventory, unallocated);
        let list = list.iter().map(|p| {
            let name = p["protection"].as_str().unwrap().to_owned();
            (name, p["usedPercent"].as_u64())
        });
        list.collect::<Vec<_>>()
    };
    let known = BTreeMap::from([(SmartPreset::Safe, 60)]);
    let both = |parity, safe| vec![("parity".to_owned(), parity), ("safe".to_owned(), safe)];
    assert_eq!(show(&inventory, &known), both(Some(30), Some(90)));
    // Without the rest of the disks, the space inside looks nearly used up.
    assert_eq!(show(&inventory, &BTreeMap::new()), both(Some(30), None));
    let full = |inventory: &Value, unallocated: &BTreeMap<_, _>| {
        fullest(&protections(inventory, unallocated)).map(|f| f["protection"].clone())
    };
    assert_eq!(full(&inventory, &known), Some(json!("safe")));
    assert_eq!(full(&inventory, &BTreeMap::new()), None);
    inventory["degradedHomes"] = json!(["p"]);
    assert_eq!(show(&inventory, &known), both(None, Some(90)));
    assert_eq!(full(&inventory, &known), Some(json!("safe")));
}
