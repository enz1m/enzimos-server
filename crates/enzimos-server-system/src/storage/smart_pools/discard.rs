//! Only an explicitly fenced, lost Fast area is eligible. Commit its
//! removal before releasing any reviewed surviving logical volume.
use super::jobs::{Job, Provider, Step};
use super::linux::{command, lvm};
use super::provision::{report, vg};
use super::{Area, Assembly, Layout, Member, RecordDisk, Result, Store, invalid, require};
use enzimos_server_protocol::SmartPreset;
use serde_json::Value;

pub(super) fn is_lost(layout: &Layout, a: &Area) -> bool {
    a.preset == SmartPreset::Fast
        && a.legs
            .iter()
            .any(|leg| layout.retired.iter().any(|m| m.records_guid == *leg))
}
fn lost<'a>(layout: &'a Layout, id: &str) -> Result<&'a Area> {
    layout
        .areas
        .iter()
        .find(|a| a.fs_uuid == id && is_lost(layout, a))
        .ok_or_else(|| invalid("no adjudicated Fast loss"))
}
/// Whether the disks that are left show that nothing was stored in a lost Fast
/// area. Each of them can have the whole directory, though not whole files.
pub(super) fn holds_nothing(pool: &str, l: &Layout, a: &Area) -> Result<bool> {
    if l.folders.iter().any(|f| f.area == a.fs_uuid) {
        return Ok(false);
    }
    offline(&a.fs_uuid)?;
    // Also verifies that these are the disks of this area.
    let paths = super::activation::probe(pool, l, a)?.paths;
    let dump = |tree| {
        let mut args = vec!["inspect-internal", "dump-tree", "--noscan", "-t", tree];
        args.extend(paths.iter().map(String::as_str));
        command("btrfs", &args)
    };
    Ok(nothing_in(&dump("root")?, &dump("5")?))
}
/// No subvolume, and nothing in the top directory.
fn nothing_in(roots: &str, top: &str) -> bool {
    let keys = |dump: &str| -> Vec<String> {
        dump.lines()
            .filter(|line| line.trim_start().starts_with("item "))
            .filter_map(|line| line.split_once("key (")?.1.split_once(')'))
            .map(|(key, _)| key.to_owned())
            .collect()
    };
    let (roots, top) = (keys(roots), keys(top));
    roots.iter().any(|key| key == "FS_TREE ROOT_ITEM 0")
        && !roots
            .iter()
            .any(|key| key.contains(" ROOT_ITEM ") && key.starts_with(|c: char| c.is_ascii_digit()))
        && top == ["256 INODE_ITEM 0", "256 INODE_REF 256"]
}
fn offline(id: &str) -> Result<()> {
    require(
        !command("findmnt", &["-rn", "-o", "UUID"])?
            .lines()
            .any(|s| s.trim() == id),
        "Fast area mounted",
    )
}
fn identity(store: &Store, pool: &str, m: &Member, a: &Area) -> Result<Option<String>> {
    report(pool, m)?;
    let lv = format!("a{}", a.fs_uuid);
    let list = lvm(
        "lvs",
        &[
            "--noheadings",
            "--separator",
            "|",
            "--units",
            "b",
            "--nosuffix",
            "-o",
            "lv_name,lv_uuid,vg_uuid,lv_tags,segtype,lv_size",
            &vg(pool, m),
        ],
    )?;
    let mut found = None;
    for line in list.lines() {
        let c = line.split('|').map(str::trim).collect::<Vec<_>>();
        require(c.len() == 6, "incomplete LV report")?;
        if c[0] == lv {
            let bytes = c[5].parse::<u64>().map_err(invalid)?;
            require(
                found.is_none()
                    && !c[1].is_empty()
                    && c[2] == m.vg_uuid
                    && c[3].split(',').any(|tag| tag == "enz_lv")
                    && c[4] == "linear"
                    && (bytes == a.devices[&m.records_guid].bytes
                        || store.lost_target(pool, &a.fs_uuid, &m.records_guid)? == Some(bytes)),
                "unverified Fast leg",
            )?;
            found = Some(c[1].to_owned());
        }
    }
    Ok(found)
}
pub(super) fn plan(store: &Store, pool: &str, l: &Layout, p: &Value) -> Result<Vec<Step>> {
    let a = lost(l, p["area"].as_str().unwrap_or_default())?;
    require(
        store.fast_mirror_replacement(pool)?.is_none(),
        "The new disk of a Fast mirror is not complete yet. Try again when it is.",
    )?;
    let empty = holds_nothing(pool, l, a).unwrap_or(false);
    require(
        p["confirm"] == l.name
            && p["discard"]
                == if empty {
                    "Finish the repair"
                } else {
                    "Discard Fast data"
                },
        "confirm permanent Fast data loss",
    )?;
    offline(&a.fs_uuid)?;
    let mut volumes = std::collections::BTreeMap::new();
    for m in l
        .members
        .iter()
        .filter(|m| a.legs.contains(&m.records_guid))
    {
        volumes.insert(
            m.records_guid.clone(),
            identity(store, pool, m, a)?.ok_or_else(|| invalid("missing Fast LV"))?,
        );
    }
    Ok(vec![Step::DiscardFast {
        area: a.fs_uuid.clone(),
        volumes,
    }])
}
pub(super) fn fenced(j: &Job, id: &str) -> Result<()> {
    lost(&j.layout, id)?;
    offline(id)?;
    for f in j.layout.folders.iter().filter(|f| f.area == id) {
        require(
            !super::readiness::published(&f.id)? && super::linux::inactive(&f.id)?,
            "Fast consumer active",
        )?;
    }
    Ok(())
}
impl Store {
    pub(super) fn discard_fast(&mut self, j: &Job, provider: &mut impl Provider) -> Result<()> {
        let [Step::DiscardFast { area, volumes }] = j.steps.as_slice() else {
            return Err(invalid("missing discard evidence"));
        };
        let a = lost(&j.layout, area)?;
        let base = j.base.as_ref().ok_or_else(|| invalid("missing base"))?;
        let pool = &j.pool;
        require(
            matches!(self.reconcile(pool)?,Assembly::Fenced(ref id) if id==&j.id),
            "discard not fenced",
        )?;
        fenced(j, area)?;
        let mut next = j.layout.clone();
        next.areas.retain(|a| a.fs_uuid != *area);
        next.folders.retain(|f| f.area != *area);
        let disks = next
            .members
            .iter()
            .cloned()
            .map(RecordDisk::open)
            .collect::<Result<Vec<_>>>()?;
        if self.history(pool)?.tip() == Some(base) {
            self.execute(j, provider)?;
            self.commit_layout(pool, Some(base), j.operation, &j.plan_digest, &next, &disks)?;
        }
        let (r, actual) = self.resolution(pool, &disks)?;
        require(
            actual == next
                && r.generation == base.generation + 1
                && r.parent.as_ref() == Some(&base.digest),
            "discard diverged",
        )?;
        for m in next
            .members
            .iter()
            .filter(|m| a.legs.contains(&m.records_guid))
        {
            report(pool, m)?;
            let device = super::linux::open_pv(m)?;
            if let Some(uuid) = identity(self, pool, m, a)? {
                require(
                    volumes.get(&m.records_guid) == Some(&uuid),
                    "Fast LV changed",
                )?;
                fenced(j, area)?;
                let lv = format!("{}/a{area}", vg(pool, m));
                lvm("lvchange", &["-an", &lv])?;
                require(
                    identity(self, pool, m, a)?.as_ref() == Some(&uuid),
                    "Fast LV changed",
                )?;
                lvm("lvremove", &["--yes", &lv])?;
                require(identity(self, pool, m, a)?.is_none(), "Fast LV not removed")?;
            }
            // Absence proves the live map only. Retry the flush even when
            // lvremove succeeded in an earlier process.
            super::failpoint("discard-flush")?;
            device.sync_all().map_err(super::unavailable)?;
        }
        self.end_job(j)?;
        drop(disks);
        self.after_repair(pool)
    }
}

#[cfg(test)]
mod tests {
    use super::nothing_in;

    #[test]
    fn only_an_area_without_folders_and_files_is_empty() {
        let roots = "\titem 3 key (FS_TREE ROOT_ITEM 0) itemoff 14949 itemsize 439\n\t\tlocation key (256 ROOT_ITEM 0) type DIR\n";
        let folder = "\titem 13 key (256 ROOT_ITEM 0) itemoff 12055 itemsize 439\n";
        let top = "\titem 0 key (256 INODE_ITEM 0) itemoff 16123 itemsize 160\n\titem 1 key (256 INODE_REF 256) itemoff 16111 itemsize 12\n";
        let file = "\titem 2 key (256 DIR_ITEM 3997812933) itemoff 16048 itemsize 63\n";
        assert!(nothing_in(roots, top));
        assert!(!nothing_in(&format!("{roots}{folder}"), top));
        assert!(!nothing_in(roots, &format!("{top}{file}")));
        assert!(!nothing_in("", ""));
    }
}
