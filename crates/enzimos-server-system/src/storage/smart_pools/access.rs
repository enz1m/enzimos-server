//! A change of people withdraws shares before its outcome is known. The
//! record kept until they are published again lets a failed or interrupted
//! change return every share of the pool to its earlier state.
use super::writers::{self, cohort::Cohort};
use super::{
    Assembly, Folder, Layout, RecordDisk, Result, Revision, Store, audit, invalid, readiness,
    require, unavailable,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Earlier {
    /// Only grants that were still valid when the change began.
    pub(super) folder: Folder,
    root: audit::RootAccess,
    /// Folders in the same home that were published for editing.
    editing: BTreeSet<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AccessChange {
    pub(super) pool: String,
    /// Absent once the change succeeded and only publication remains.
    pub(super) earlier: Option<Earlier>,
    /// Accounts of each folder that was published when the change began.
    pub(super) shares: BTreeMap<String, BTreeMap<String, String>>,
}

static CHANGING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Store is released while Samba drains. A periodic refresh must not treat
/// that gap as an interrupted change.
pub(super) struct Changing(String);

impl Changing {
    pub(super) fn begin(pool: &str) -> Result<Self> {
        let mut pools = CHANGING
            .lock()
            .map_err(|_| unavailable("share change state unavailable"))?;
        require(
            pools.insert(pool.to_owned()),
            "share policy change in progress",
        )?;
        Ok(Self(pool.to_owned()))
    }
    pub(super) fn active(pool: &str) -> bool {
        CHANGING.lock().is_ok_and(|pools| pools.contains(pool))
    }
}

impl Drop for Changing {
    fn drop(&mut self) {
        if let Ok(mut pools) = CHANGING.lock() {
            pools.remove(&self.0);
        }
    }
}

fn path(pool: &str) -> String {
    format!("pools/{pool}/access-change")
}

impl AccessChange {
    pub(super) fn capture(store: &Store, pool: &str, layout: &Layout, id: &str) -> Result<Self> {
        let mut folder = layout
            .folders
            .iter()
            .find(|f| f.id == id && f.retained_until.is_none())
            .ok_or_else(|| invalid("missing folder"))?
            .clone();
        let root = audit::root_access(pool, layout, &folder)?;
        {
            let issued = store.issued_filter()?;
            folder.grants.retain(|g| issued(id, g));
        }
        let mut shares = BTreeMap::new();
        let mut editing = BTreeSet::new();
        for share in readiness::published_shares(pool)? {
            if share.editing && share.folder.area == folder.area {
                editing.insert(share.folder.id.clone());
            }
            shares.insert(share.folder.id, share.users);
        }
        Ok(Self {
            pool: pool.to_owned(),
            earlier: Some(Earlier {
                folder,
                root,
                editing,
            }),
            shares,
        })
    }

    #[cfg(test)]
    pub(super) fn fixture(pool: &str, folder: &Folder) -> Self {
        let users = folder
            .grants
            .iter()
            .map(|g| (g.account_uid.clone(), g.name_at_grant.clone()))
            .collect();
        Self {
            pool: pool.to_owned(),
            earlier: Some(Earlier {
                folder: folder.clone(),
                root: audit::RootAccess::default(),
                editing: BTreeSet::new(),
            }),
            shares: BTreeMap::from([(folder.id.clone(), users)]),
        }
    }
}

impl Store {
    pub(super) fn access_change(&self, pool: &str) -> Result<Option<AccessChange>> {
        let path = path(pool);
        if !self.journal.exists(&path)? {
            return Ok(None);
        }
        self.journal.single(&path)
    }

    pub(super) fn record_access_change(&self, change: &AccessChange) -> Result<()> {
        self.journal.replace(&path(&change.pool), &Some(change))
    }

    /// Finish a change left behind by a stopped service.
    pub fn resume_access_change(&mut self, pool: &str) -> Result<()> {
        let Some(change) = self.access_change(pool)? else {
            return Ok(());
        };
        let key = (pool.to_owned(), "access".to_owned());
        if !writers::due(&key) || self.access_waits(pool, &change)? {
            return Ok(());
        }
        let settled = self.settle_access_change(&change);
        // Each attempt can close every folder of the pool for a moment.
        writers::settled(key, settled.is_err());
        settled
    }

    /// Nothing can be put back in a home that is read-only until its check.
    fn access_waits(&self, pool: &str, change: &AccessChange) -> Result<bool> {
        let Some(earlier) = &change.earlier else {
            return Ok(false);
        };
        let layout = self.verified_layout(pool)?;
        let area = &earlier.folder.area;
        Ok(layout.home_closed(area) || writers::awaits_check(pool, &layout, area))
    }

    /// The record stays until access is back as it was. A share that then
    /// fails to publish is left to the periodic refresh.
    pub(super) fn settle_access_change(&mut self, change: &AccessChange) -> Result<()> {
        self.journal.still()?;
        let pool = &change.pool;
        if let Some(earlier) = &change.earlier {
            self.revert_access(pool, earlier)?;
        }
        let published = self.republish(change);
        self.clear_access_change(pool)?;
        published
    }

    pub(super) fn clear_access_change(&self, pool: &str) -> Result<()> {
        self.journal.replace(&path(pool), &None::<AccessChange>)
    }

    pub(super) fn ready(&mut self, pool: &str) -> Result<(Revision, Box<Layout>)> {
        if let Assembly::Ready { revision, layout } = self.reconcile(pool)? {
            return Ok((revision, layout));
        }
        self.activate(pool, false)?;
        let Assembly::Ready { revision, layout } = self.reconcile(pool)? else {
            return Err(invalid("pool not ready"));
        };
        Ok((revision, layout))
    }

    fn revert_access(&mut self, pool: &str, earlier: &Earlier) -> Result<()> {
        let area = &earlier.folder.area;
        let (mut revision, mut layout) = self.ready(pool)?;
        let live = Cohort::lookup_home(pool, area).filter(|c| c.admitting());
        if layout.writer_epoch_for(area).is_some() && live.is_none() {
            if let Some(cohort) = Cohort::lookup_home(pool, area) {
                readiness::stop_area_folders(pool, area)?;
                readiness::catch_up_writers(&revision, &layout)?;
                readiness::detach_area_folders(&layout, area)?;
                cohort.retire(self)?;
            } else {
                self.activate_at_start(pool)?;
            }
            (revision, layout) = self.ready(pool)?;
        }
        readiness::catch_up_writers(&revision, &layout)?;
        let Some(current) = layout
            .folders
            .iter()
            .find(|f| f.id == earlier.folder.id && f.retained_until.is_none())
        else {
            return Ok(());
        };
        if !self.access_intact(current, &earlier.folder)? {
            let root = super::writers::home_mount_path(pool, &layout, area)?;
            require(
                !super::activation::option(&root, "ro")?,
                "this storage can't be written yet",
            )?;
            readiness::stop(&current.id)?;
            audit::restore_root_access(pool, &layout, current, &earlier.root)?;
            let disks = layout
                .members
                .iter()
                .cloned()
                .map(RecordDisk::open)
                .collect::<Result<Vec<_>>>()?;
            let (next, reverted) =
                self.revert_grants(&revision, &layout, &earlier.folder, &disks)?;
            if !Cohort::lookup_all(pool).is_empty() {
                readiness::advance_writers(&revision, &next, &reverted)?;
                Cohort::advance_pool_heads(pool, &next);
            }
            *layout = reverted;
        }
        if let Some(cohort) = live {
            let id = &earlier.folder.id;
            if earlier.editing.contains(id) && !cohort.permits_folder(id) {
                let folder = layout
                    .folders
                    .iter()
                    .find(|f| f.id == *id)
                    .ok_or_else(|| invalid("missing folder"))?;
                cohort.prepare_folder(self, folder)?;
            } else {
                self.close_idle(pool, &cohort)?;
            }
            return Ok(());
        }
        Ok(())
    }

    /// Closes a home that nobody edits any more, unless that would close a
    /// share. Closing the last open home closes every share of the pool. A
    /// home left open does no harm.
    pub(super) fn close_idle(&mut self, pool: &str, home: &Arc<Cohort>) -> Result<()> {
        if !home.idle() || super::pool_shared(pool) {
            return Ok(());
        }
        let last = Cohort::lookup_all(pool).len() == 1;
        let shared = |f: &Folder| f.retained_until.is_none() && !f.grants.is_empty();
        if self
            .verified_layout(pool)?
            .folders
            .iter()
            .any(|f| shared(f) && (last || f.area == home.area))
        {
            return Ok(());
        }
        readiness::stop_area_folders(pool, &home.area)?;
        home.retire(self)
    }

    fn access_intact(&self, current: &Folder, earlier: &Folder) -> Result<bool> {
        Ok(current.previous_versions == earlier.previous_versions
            && self.restored_grants(earlier)?.as_ref() == Some(&current.grants))
    }

    /// The changed grants already superseded the earlier ones, so those are
    /// issued again. Accounts deleted meanwhile stay out.
    pub(super) fn revert_grants(
        &mut self,
        base: &Revision,
        layout: &Layout,
        earlier: &Folder,
        disks: &[RecordDisk],
    ) -> Result<(Revision, Layout)> {
        let deleted = self.deleted_accounts()?;
        let kept = || {
            earlier
                .grants
                .iter()
                .filter(|g| !deleted.contains(&g.account_uid))
        };
        let users = kept()
            .map(|g| (g.account_uid.clone(), g.name_at_grant.clone()))
            .collect();
        let editors = kept()
            .filter(|g| g.edit == Some(true))
            .map(|g| g.account_uid.clone())
            .collect();
        let mut next = layout.clone();
        let folder = next
            .folders
            .iter_mut()
            .find(|f| f.id == earlier.id && f.retained_until.is_none())
            .ok_or_else(|| invalid("missing folder"))?;
        folder.grants = match self.restored_grants(earlier)? {
            Some(issued) => issued,
            None => self.write_grants(&earlier.id, &users, &editors)?,
        };
        folder.previous_versions = earlier.previous_versions;
        let review = super::records::digest(&super::records::encode(&(base, &*folder))?);
        let revision = self.maintain_layout(
            base,
            enzimos_server_protocol::SmartOperation::SmartPoolPrincipalMap,
            &review,
            &next,
            disks,
        )?;
        Ok((revision, next))
    }

    fn republish(&mut self, change: &AccessChange) -> Result<()> {
        let pool = &change.pool;
        let enabled = change
            .shares
            .values()
            .flatten()
            .map(|(uid, name)| (uid.clone(), name.clone()))
            .collect();
        let (revision, layout) = self.reopen_writers(pool, &enabled)?;
        let mut result = Ok(());
        for id in change.shares.keys() {
            let live = layout
                .folders
                .iter()
                .any(|f| f.id == *id && f.retained_until.is_none() && !f.grants.is_empty());
            if !live || readiness::intact(id)? {
                continue;
            }
            if let Err(e) = self.publish(&revision, &layout, id, &enabled) {
                tracing::warn!(%pool, folder = %id, %e, "share not published after an access change");
                result = Err(e);
            }
        }
        result
    }
}
