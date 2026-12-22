//! Consume mdmonitor events even when the array came up before the API.
use std::{path::Path, time::Duration};

use enzimos_server_protocol::NotificationLevel::{Error, Info, Success};

use crate::{AppState, dashboard, error::Result, inbox};

async fn report(state: &AppState, record: &str) -> Result<()> {
    let fields = record.lines().collect::<Vec<_>>();
    let [event, uuid, array, degraded, member] = fields.as_slice() else {
        return Ok(());
    };
    // md device numbers can change across assemblies. A missing spare and a
    // degraded array are independent, even when both refer to the same UUID.
    let key = format!("md:{uuid}");
    let spare = format!("md-spare:{uuid}");
    let event_text = describe_event(event);
    let detail = if member.is_empty() {
        format!("{event_text} ({array})")
    } else {
        format!("{event_text} ({array}, {member})")
    };
    match *event {
        "SpareAvailable" if *degraded == "0" && inbox::active(state, &spare).await? => {
            dashboard::condition(
                state,
                "pools",
                &spare,
                Success,
                format!("RAID spare available on {array}"),
                detail,
            )
            .await?;
        }
        "FailSpare" | "SparesMissing" => {
            dashboard::condition(
                state,
                "pools",
                &spare,
                Error,
                format!("RAID spare unavailable on {array}"),
                detail,
            )
            .await?;
        }
        "Fail" | "DegradedArray" => {
            dashboard::condition(
                state,
                "pools",
                &key,
                Error,
                format!("RAID array {array} is degraded"),
                detail,
            )
            .await?;
        }
        "RebuildStarted" => {
            dashboard::notify_about(
                state,
                "pools",
                Info,
                format!("RAID rebuild started on {array}"),
                detail,
            )
            .await?;
        }
        "RebuildFinished" | "SpareActive" | "NewArray" => {
            if *degraded == "0" && inbox::active(state, &key).await? {
                dashboard::condition(
                    state,
                    "pools",
                    &key,
                    Success,
                    format!("RAID array {array} is healthy again"),
                    detail,
                )
                .await?;
            } else if *event != "NewArray" {
                dashboard::notify_about(
                    state,
                    "pools",
                    Info,
                    describe_event(event).to_owned(),
                    detail,
                )
                .await?;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn drain(state: &AppState, dir: &Path) -> Result<()> {
    let mut files = std::fs::read_dir(dir)
        .map_err(crate::error::Error::internal)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(crate::error::Error::internal)?;
    files.sort_unstable();
    for file in files {
        let record = std::fs::read_to_string(&file).map_err(crate::error::Error::internal)?;
        report(state, &record).await?;
        std::fs::remove_file(file).map_err(crate::error::Error::internal)?;
    }
    Ok(())
}

pub(crate) fn spawn(state: AppState) {
    let dir = Path::new("/run/enzimos-server-md");
    if !dir.is_dir() {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            if let Err(e) = drain(&state, dir).await {
                tracing::warn!(message=%e.message, "could not process RAID events");
            }
        }
    });
}

fn describe_event(event: &str) -> &str {
    match event {
        "SpareAvailable" => "Spare disk is available",
        "FailSpare" | "SparesMissing" => "Spare disk is unavailable",
        "Fail" | "DegradedArray" => "Storage array is degraded",
        "RebuildStarted" => "Storage array rebuild started",
        "RebuildFinished" => "Storage array rebuild finished",
        "SpareActive" => "Spare disk activated",
        "NewArray" => "Storage array assembled",
        _ => "Storage array updated",
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn md_events_use_plain_english() {
        assert_eq!(describe_event("RebuildStarted"), "Storage array rebuild started");
        assert_eq!(describe_event("RebuildFinished"), "Storage array rebuild finished");
        assert_eq!(describe_event("SpareActive"), "Spare disk activated");
    }

    use super::*;

    #[tokio::test]
    async fn a_failure_queued_before_startup_precedes_its_recovery() {
        let state = AppState::for_tests(None).0;
        let queue = tempfile::tempdir().unwrap();
        let dir = queue.path();
        std::fs::write(dir.join("2"), "RebuildFinished\na\n/dev/md0\n0\n\n").unwrap();
        std::fs::write(dir.join("1"), "Fail\na\n/dev/md0\n1\n/dev/sda\n").unwrap();
        drain(&state, dir).await.unwrap();
        assert!(dir.read_dir().unwrap().next().is_none());
        assert!(!inbox::active(&state, "md:a").await.unwrap());
        let count: i64 = state.store.run(|db| {
            Ok(db.query_row("SELECT count(*) FROM notifications WHERE category='storage' AND critical AND condition IS NULL", [], |row| row.get(0))?)
        }).await.unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn only_healthy_rebuilds_resolve_the_matching_array() {
        let state = AppState::for_tests(None).0;
        for event in [
            "Fail",
            "DegradedArray",
            "SparesMissing",
            "RebuildStarted",
            "RebuildFinished",
        ] {
            report(&state, &format!("{event}\na\n/dev/md0\n1\n/dev/sda\n"))
                .await
                .unwrap();
        }
        report(&state, "SpareActive\nb\n/dev/md0\n0\n\n")
            .await
            .unwrap();
        assert!(inbox::active(&state, "md:a").await.unwrap());
        report(&state, "RebuildFinished\na\n/dev/md1\n0\n\n")
            .await
            .unwrap();
        assert!(!inbox::active(&state, "md:a").await.unwrap());
        assert!(inbox::active(&state, "md-spare:a").await.unwrap());
        report(&state, "SpareAvailable\na\n/dev/md1\n0\n\n")
            .await
            .unwrap();
        assert!(!inbox::active(&state, "md-spare:a").await.unwrap());
    }
}
