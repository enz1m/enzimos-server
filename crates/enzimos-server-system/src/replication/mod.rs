//! Replication decisions are durable. Finishing a native receive never
//! publishes a recovery point by itself.
pub mod budget;
mod control;
pub mod journal;
pub mod native;
pub mod stream;
pub use control::request;
mod pipes;
mod transfer;
pub use transfer::watch;

pub(crate) fn ensure_no_raw_send(pool: &str) -> Result<(), crate::operation::Refusal> {
    use crate::operation::Refusal;
    let busy = journal::transaction(|db| {
        Ok(db
            .jobs
            .values()
            .any(|job| transfer::pins_wrapping_key(job, pool)))
    })
    .map_err(|_| {
        Refusal(
            "replication-unavailable",
            "cannot verify raw transfer state".into(),
        )
    })?;
    if busy {
        return Err(Refusal(
            "pool-in-use",
            "finish or cancel raw replication before rotating keys".into(),
        ));
    }
    Ok(())
}

pub(crate) fn check_dataset_change(dataset: &str) -> Result<(), crate::operation::Refusal> {
    if journal::transaction(|db| {
        Ok(db.jobs.values().any(|j| {
            j.source.dataset == dataset
                && (j.enabled || j.intent.is_some() || !j.pins.is_empty() || !j.retiring.is_empty())
        }))
    })
    .map_err(|_| {
        crate::operation::Refusal(
            "replication-unavailable",
            "Cannot verify replication jobs".into(),
        )
    })? {
        return Err(crate::operation::Refusal(
            "pool-in-use",
            "Retire replication for this dataset and wait for cleanup first".into(),
        ));
    }
    Ok(())
}

/// Keep the lease deadline independent of slow ZFS maintenance.
pub fn expire_leases() {
    pipes::cancel(None, None);
}

/// Snapshot the exact private dataset and snapshot identities for a
/// destructive review. Include unmounted clones and stranded receives even
/// when no corresponding entry survives in the ledger.
pub(crate) fn deletion_review(pool: &str) -> Result<Vec<String>, crate::operation::Refusal> {
    use crate::operation::Refusal;
    let unavailable = |_| {
        Refusal(
            "replication-unavailable",
            "Cannot verify replication storage".into(),
        )
    };
    let prefix = format!("{pool}/");
    let busy = journal::transaction(|db| {
        let sending = db.jobs.values().any(|j| {
            j.source.dataset.starts_with(&prefix)
                && (j.enabled || j.intent.is_some() || !j.pins.is_empty() || !j.retiring.is_empty())
        });
        let receiving = db
            .targets
            .iter()
            .filter(|(_, d)| d.pool == pool)
            .any(|(id, _)| {
                db.receivers.get(id).is_none_or(|r| {
                    r.enabled || r.candidate.is_some() || r.discard.is_some() || r.pruning.is_some()
                })
            });
        Ok(sending || receiving)
    })
    .map_err(unavailable)?;
    if busy {
        return Err(Refusal(
            "pool-in-use",
            "Retire replication jobs, revoke incoming grants and wait for cleanup first".into(),
        ));
    }
    let path = format!("{prefix}.enzimos-replica-");
    let rows = native::zfs(&[
        "list",
        "-Hpr",
        "-t",
        "filesystem,snapshot",
        "-o",
        "name,guid",
        pool,
    ])
    .map_err(unavailable)?;
    let mut identities: Vec<_> = rows
        .lines()
        .filter(|s| s.starts_with(&path))
        .map(str::to_owned)
        .collect();
    identities.sort();
    Ok(identities)
}
