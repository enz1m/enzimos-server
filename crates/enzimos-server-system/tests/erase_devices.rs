//! Erasing whole disks on real block devices: run as root on a disposable
//! machine whose spare disks carry the serials below (virtio disks named
//! `/dev/disk/by-id/virtio-SERIAL`). Every disk here is overwritten.
//!
//! `cargo test --test erase_devices -- --ignored --test-threads=1`

use std::os::unix::fs::FileExt;
use std::sync::Arc;

use enzimos_server_protocol::DiskRole;
use enzimos_server_system::operation::Refusal;
use enzimos_server_system::provider::Provider;
use enzimos_server_system::storage::erase::{DiskErase, Prepared, contents, erase};
use enzimos_server_system::storage::inventory;
use enzimos_server_system::storage::pools::PlannedDisk;
use enzimos_server_system::storage::state::{Durable, StateFiles};
use serde_json::json;

const DISKS: [&str; 6] = [
    "ERASE-ZFS",
    "ERASE-BTRFS",
    "ERASE-BUSY",
    "ERASE-POOL",
    "ERASE-OTHER",
    "ERASE-SPARE",
];
/// Past every signature area of a 1 GiB disk.
const SENTINEL_AT: u64 = 600 << 20;
/// Inside the first and last signature areas of a 1 GiB disk.
const EDGES: [u64; 2] = [2 << 20, (1 << 30) - (2 << 20)];

fn sh(command: &str) -> (bool, String) {
    let out = std::process::Command::new("bash")
        .args(["-c", command])
        .output()
        .expect("bash runs");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

fn ok(command: &str) -> String {
    let (success, text) = sh(command);
    assert!(success, "{command}: {text}");
    text
}

fn link(serial: &str) -> String {
    format!("/dev/disk/by-id/virtio-{serial}")
}

fn kname(serial: &str) -> String {
    std::fs::canonicalize(link(serial))
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn listed(serial: &str) -> enzimos_server_protocol::StorageDisk {
    let disks = inventory::gather(&Durable::default()).unwrap();
    let disk = disks
        .into_iter()
        .find(|d| d.by_id == link(serial))
        .unwrap_or_else(|| panic!("{serial} isn't in the inventory"));
    assert_eq!(disk.disk.serial, serial);
    disk
}

fn planned(serial: &str) -> PlannedDisk {
    PlannedDisk::of(&listed(serial))
}

/// Reviews the disk as it is now and erases it.
fn erase_now(serial: &str) -> Result<Prepared, Refusal> {
    let disk = planned(serial);
    let review = contents(&disk.by_id).unwrap();
    erase(&disk, &review)
}

fn children(serial: &str) -> Vec<String> {
    let dir = format!("/sys/block/{}", kname(serial));
    let mut out: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("partition").exists())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    out.sort();
    out
}

fn sentinel(serial: &str) -> Vec<u8> {
    serial.bytes().cycle().take(4096).collect()
}

fn put_sentinel(serial: &str, at: u64) {
    let disk = std::fs::OpenOptions::new()
        .write(true)
        .open(link(serial))
        .unwrap();
    disk.write_all_at(&sentinel(serial), at).unwrap();
    disk.sync_all().unwrap();
}

fn bytes_at(serial: &str, at: u64) -> Vec<u8> {
    let mut buf = vec![0u8; 4096];
    std::fs::File::open(link(serial))
        .unwrap()
        .read_exact_at(&mut buf, at)
        .unwrap();
    buf
}

/// The disk's partition table, or "no table"; any other failure fails.
fn table(serial: &str) -> String {
    let (has_table, text) = sh(&format!("sfdisk --dump {}", link(serial)));
    if has_table {
        return text;
    }
    assert!(
        text.contains("does not contain a recognized partition table"),
        "sfdisk on {serial}: {text}"
    );
    "no table".into()
}

/// What a disk shows: its table, the kernel's partitions, its sentinel and
/// the bytes in its first and last signature areas.
#[derive(Debug, PartialEq)]
struct Look {
    table: String,
    children: Vec<String>,
    sentinel: Vec<u8>,
    edges: Vec<Vec<u8>>,
}

fn look(serial: &str) -> Look {
    Look {
        table: table(serial),
        children: children(serial),
        sentinel: bytes_at(serial, SENTINEL_AT),
        edges: EDGES.iter().map(|at| bytes_at(serial, *at)).collect(),
    }
}

fn others(serial: &str) -> Vec<(&'static str, Look)> {
    DISKS
        .iter()
        .filter(|d| **d != serial)
        .map(|d| (*d, look(d)))
        .collect()
}

/// Starts a disk from nothing, with its sentinels.
fn fresh(serial: &str) {
    ok(&format!("wipefs -a -f {} && udevadm settle", link(serial)));
    put_sentinel(serial, SENTINEL_AT);
    for at in EDGES {
        put_sentinel(serial, at);
    }
}

/// `(start, size)` of each partition the kernel lists, in bytes.
fn extents(serial: &str) -> Vec<(u64, u64)> {
    children(serial)
        .iter()
        .map(|c| {
            let read = |f: &str| -> u64 {
                std::fs::read_to_string(format!("/sys/block/{}/{c}/{f}", kname(serial)))
                    .unwrap()
                    .trim()
                    .parse()
                    .unwrap()
            };
            (read("start") * 512, read("size") * 512)
        })
        .collect()
}

fn partition(serial: &str, script: &str) {
    ok(&format!(
        "printf '{script}' | sfdisk --quiet {} && udevadm settle",
        link(serial)
    ));
}

fn assert_erased(serial: &str, old: &[(u64, u64)]) {
    assert_eq!(
        children(serial),
        Vec::<String>::new(),
        "{serial} partitions"
    );
    assert_eq!(table(serial), "no table");
    let probe = ok(&format!("wipefs --no-act --json {}", link(serial)));
    assert!(!probe.contains("\"type\""), "{serial} still shows {probe}");
    // Where the old partitions began and ended, nothing is left.
    for &(start, size) in old {
        for at in [start, start + size - 4096] {
            assert!(
                bytes_at(serial, at).iter().all(|b| *b == 0),
                "{serial} at {at}"
            );
        }
    }
    assert_eq!(listed(serial).role, DiskRole::Empty);
}

#[test]
#[ignore = "erases real disks"]
fn a_released_zfs_disk_is_erased() {
    let disk = "ERASE-ZFS";
    fresh(disk);
    ok(&format!("zpool create -f -m /run/ez ez {}", link(disk)));
    ok("dd if=/dev/urandom of=/run/ez/data bs=1M count=8 status=none && zpool sync ez");
    ok("zpool destroy ez");
    // Released, not erased: the old pool is still recognisable.
    assert!(matches!(listed(disk).role, DiskRole::ZfsMember { ref pool, .. } if pool == "ez"));
    assert_eq!(children(disk).len(), 2);
    let old = extents(disk);
    let before = others(disk);
    let prepared = erase_now(disk).unwrap();
    assert_eq!(prepared.by_id, link(disk));
    prepared.still().unwrap();
    assert_erased(disk, &old);
    assert_eq!(others(disk), before);
}

#[test]
#[ignore = "erases real disks"]
fn a_released_btrfs_disk_is_erased_through_the_operation() {
    let disk = "ERASE-BTRFS";
    fresh(disk);
    partition(disk, "label: gpt\\nsize=500MiB\\n");
    let part = format!("{}-part1", link(disk));
    ok(&format!("mkfs.btrfs -q -f -L eb {part}"));
    ok(&format!(
        "mkdir -p /run/eb && mount {part} /run/eb && echo old > /run/eb/file && umount /run/eb"
    ));
    assert!(matches!(
        listed(disk).role,
        DiskRole::PlainData { ref filesystem, ref label } if filesystem == "btrfs" && label == "eb"
    ));
    let old = extents(disk);
    let before = others(disk);
    let dir = tempfile::tempdir().unwrap();
    let operation = DiskErase {
        state: StateFiles::new(
            dir.path().join("storage.json"),
            dir.path().join("runtime.json"),
        ),
    };
    let plan = operation
        .plan(&json!({ "disk": listed(disk).disk.id }))
        .unwrap();
    assert_eq!(plan["erases"], "disk");
    assert_eq!(plan["disks"][0]["byId"], link(disk));
    assert!(plan["contents"][link(disk)].to_string().contains("btrfs"));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(operation.run(plan, Arc::new(|_: &str| {})))
        .unwrap();
    assert_erased(disk, &old);
    assert_eq!(others(disk), before);
}

#[test]
#[ignore = "erases real disks"]
fn a_disk_with_a_mounted_or_held_partition_is_refused() {
    let disk = "ERASE-BUSY";
    fresh(disk);
    partition(disk, "label: gpt\\nsize=300MiB\\nsize=+\\n");
    let p1 = format!("{}-part1", link(disk));
    let p2 = format!("{}-part2", link(disk));
    put_sentinel(disk, 100 << 20);
    ok(&format!(
        "mkfs.ext4 -q -F {p2} && mkdir -p /run/em && mount {p2} /run/em"
    ));
    let mine = look(disk);
    let before = others(disk);
    let refused = erase_now(disk).unwrap_err();
    assert_eq!(refused.0, "disk-busy", "{}", refused.1);
    assert!(refused.1.contains("is in use"), "{}", refused.1);
    ok("umount /run/em");
    // Held by a device-mapper table rather than mounted.
    ok(&format!(
        "dmsetup create em-hold --table \"0 2048 linear $(readlink -f {p1}) 0\""
    ));
    let refused = erase_now(disk).unwrap_err();
    ok("dmsetup remove em-hold");
    assert_eq!(refused.0, "disk-busy", "{}", refused.1);
    assert!(refused.1.contains("is in use"), "{}", refused.1);
    assert_eq!(look(disk), mine);
    assert_eq!(bytes_at(disk, 100 << 20), sentinel(disk));
    assert_eq!(others(disk), before);
}

#[test]
#[ignore = "erases real disks"]
fn an_imported_pool_member_is_refused() {
    let disk = "ERASE-POOL";
    fresh(disk);
    ok(&format!("zpool create -f -m /run/ep ep {}", link(disk)));
    ok("dd if=/dev/urandom of=/run/ep/data bs=1M count=8 status=none && zpool sync ep");
    let sum = ok("sha256sum /run/ep/data");
    let before_table = table(disk);
    let parts = children(disk);
    let before = others(disk);
    let refused = erase_now(disk).unwrap_err();
    assert_eq!(refused.0, "disk-busy", "{}", refused.1);
    assert!(refused.1.contains("is in use"), "{}", refused.1);
    assert_eq!(table(disk), before_table);
    assert_eq!(children(disk), parts);
    assert!(ok("zpool status -x ep").contains("is healthy"));
    ok("zpool scrub -w ep");
    assert_eq!(ok("sha256sum /run/ep/data"), sum);
    assert!(ok("zpool status ep").contains("errors: No known data errors"));
    assert_eq!(others(disk), before);
    ok("zpool destroy ep");
}

#[test]
#[ignore = "erases real disks"]
fn another_disk_behind_the_confirmed_path_is_refused() {
    let disk = "ERASE-OTHER";
    fresh(disk);
    fresh("ERASE-SPARE");
    partition(disk, "label: gpt\\nsize=100MiB\\n");
    let confirmed = planned(disk);
    let review = contents(&confirmed.by_id).unwrap();
    let before = others("");
    // The confirmed disk was replaced: another disk is at its path.
    let swapped = PlannedDisk {
        by_id: link("ERASE-SPARE"),
        ..confirmed.clone()
    };
    let refused = erase(&swapped, &review).unwrap_err();
    assert_eq!(refused.0, "plan-stale", "{}", refused.1);
    assert!(refused.1.contains("not the confirmed"), "{}", refused.1);
    // The same disk, but not the size that was confirmed.
    let resized = PlannedDisk {
        size_bytes: confirmed.size_bytes - 512,
        ..confirmed.clone()
    };
    let refused = erase(&resized, &review).unwrap_err();
    assert_eq!(refused.0, "plan-stale", "{}", refused.1);
    assert!(refused.1.contains("not the confirmed"), "{}", refused.1);
    // A kernel name can point at any disk after a restart.
    let by_name = PlannedDisk {
        by_id: format!("/dev/{}", kname(disk)),
        ..confirmed.clone()
    };
    let refused = erase(&by_name, &review).unwrap_err();
    assert_eq!(refused.0, "disk-no-identity", "{}", refused.1);
    // The confirmed disk is gone.
    let gone = PlannedDisk {
        by_id: link("ERASE-GONE"),
        ..confirmed.clone()
    };
    let refused = erase(&gone, &review).unwrap_err();
    assert_eq!(refused.0, "plan-stale", "{}", refused.1);
    assert!(refused.1.contains("is gone"), "{}", refused.1);
    assert_eq!(others(""), before);
    assert_eq!(bytes_at(disk, SENTINEL_AT), sentinel(disk));
    assert_eq!(
        bytes_at("ERASE-SPARE", SENTINEL_AT),
        sentinel("ERASE-SPARE")
    );
}

#[test]
#[ignore = "erases real disks"]
fn a_disk_formatted_after_its_review_is_refused() {
    let disk = "ERASE-SPARE";
    fresh(disk);
    let confirmed = planned(disk);
    let review = contents(&confirmed.by_id).unwrap();
    // Between the review and the run, the empty disk gets a file system.
    ok(&format!("mkfs.ext4 -q -F {} && udevadm settle", link(disk)));
    let mine = look(disk);
    let before = others(disk);
    let refused = erase(&confirmed, &review).unwrap_err();
    assert_eq!(refused.0, "plan-stale", "{}", refused.1);
    assert!(
        refused.1.contains("changed since it was reviewed"),
        "{}",
        refused.1
    );
    assert!(ok(&format!("blkid -p -o value -s TYPE {}", link(disk))).contains("ext4"));
    assert_eq!(look(disk), mine);
    assert_eq!(others(disk), before);
}

#[test]
#[ignore = "erases real disks"]
fn a_read_fault_is_not_nothing_found() {
    let disk = "ERASE-SPARE";
    fresh(disk);
    // The first half reads from the disk, the second half fails every read.
    let dev = std::fs::canonicalize(link(disk)).unwrap();
    ok(&format!(
        "printf '0 1048576 linear {0} 0\\n1048576 1048576 error\\n' | dmsetup create erase-fault",
        dev.display()
    ));
    let probed = contents("/dev/mapper/erase-fault");
    ok("dmsetup remove erase-fault");
    let refused = probed.unwrap_err();
    assert_eq!(refused.0, "command-failed", "{}", refused.1);
    // The probe itself or the direct read of its ranges catches it.
    assert!(
        refused.1.contains("reading the disk") || refused.1.contains("probing"),
        "{}",
        refused.1
    );
}
