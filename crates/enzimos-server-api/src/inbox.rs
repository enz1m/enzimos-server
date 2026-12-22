use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, post},
};
use enzimos_server_protocol::{Notification, NotificationLevel, Role};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    AppState,
    auth::{Admin, SignedIn},
    error::{Error, Result},
    store,
};

pub(crate) const SCHEMA: &str = "
ALTER TABLE notifications ADD COLUMN category TEXT NOT NULL DEFAULT 'system';
ALTER TABLE notifications ADD COLUMN condition TEXT;
ALTER TABLE notifications ADD COLUMN updated INTEGER;
ALTER TABLE notifications ADD COLUMN critical INTEGER NOT NULL DEFAULT 0;
UPDATE notifications SET critical=1 WHERE level='error';
-- Recheck legacy samples once. Known pools must still report an unavailable state.
DELETE FROM disk_health WHERE disk_id NOT GLOB 'pool:*';
UPDATE disk_health SET health='online' WHERE disk_id GLOB 'pool:*';
DELETE FROM settings WHERE key GLOB 'temperature:*' OR key GLOB 'replication:*';
CREATE UNIQUE INDEX active_condition ON notifications(condition) WHERE condition IS NOT NULL;
CREATE TABLE notification_state (
    account INTEGER REFERENCES accounts(id) ON DELETE CASCADE,
    item INTEGER REFERENCES notifications(id) ON DELETE CASCADE,
    dismissed INTEGER,
    PRIMARY KEY(account,item)
) WITHOUT ROWID;
CREATE INDEX notification_receipts ON notification_state(item);
INSERT INTO notification_state(account,item)
 SELECT a.id,n.id FROM accounts a, notifications n WHERE a.role='admin' AND n.read;
";

// A federated session can grant a different role than the local account.
const INBOX: &str = "WITH inbox AS (
 SELECT n.*,s.dismissed,s.item IS NOT NULL AS seen,s.dismissed IS NOT NULL AS hidden,
        n.condition IS NOT NULL AND n.critical AND s.dismissed IS NULL AS pinned
 FROM notifications n LEFT JOIN notification_state s ON s.item=n.id AND s.account=?1
    AND (n.condition IS NULL OR s.dismissed IS NULL OR s.dismissed>?3-86400)
 WHERE ?2 OR n.category='apps'
)";

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/activity", get(activity))
        .route("/notifications", get(list))
        .route("/notifications/summary", get(summary))
        .route("/notifications/{id}/read", post(read))
        .route("/notifications/{id}/dismiss", post(dismiss))
        .route("/notifications/read-all", post(read_all))
        .route("/notifications/read", post(legacy_read))
}

pub(crate) fn record(
    db: &mut Connection,
    at: i64,
    event: &str,
    key: Option<&str>,
    level: NotificationLevel,
    title: &str,
    body: &str,
) -> Result<(Notification, Option<NotificationLevel>)> {
    use NotificationLevel::*;
    let category = match event {
        "system" if key == Some("certificate") => "security",
        "system" if key == Some("ddns") => "network",
        "pools" | "checks" => "storage",
        "smart" | "burn-in" | "disks" => "disks",
        "temperature" if key.is_some_and(|k| k.starts_with("temperature:")) => "disks",
        "replication" | "backups" => "backups",
        "apps" | "vms" | "network" | "power" | "updates" | "security" => event,
        _ => "system",
    };
    let critical = level == Error
        || (event == "disks" && body.contains("sectors"))
        || key == Some("ups:battery") && level == Warning;
    let tx = db.transaction()?;
    let active = key.filter(|k| {
        matches!(level, Warning | Error) || (level == Info && k.starts_with("rebuild:"))
    });
    let mut resolved_from = None;
    if let Some(key) = key
        && active.is_none()
    {
        let prior: Option<String> = tx
            .query_row(
                "SELECT level FROM notifications WHERE condition=?",
                [key],
                |r| r.get(0),
            )
            .optional()?;
        resolved_from = prior.map(|l| match l.as_str() {
            "error" => Error,
            "warning" => Warning,
            "success" => Success,
            _ => Info,
        });
        resolve(&tx, key, at)?;
    }
    let previous = tx
        .query_row(
            "SELECT id,critical,level FROM notifications WHERE condition=?",
            [active],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let note = if let Some((id, was_critical, old)) = previous {
        if (critical && !was_critical) || (level == Error && old != "error") {
            tx.execute("DELETE FROM notification_state WHERE item=?", [id])?;
        }
        tx.execute(
            "UPDATE notifications SET updated=?,level=?,title=?,body=?,critical=? WHERE id=?",
            params![at, store::level_name(level), title, body, critical, id],
        )?;
        Notification {
            id,
            at,
            level,
            title: title.into(),
            body: body.into(),
            read: false,
        }
    } else {
        let n = store::insert_notification(&tx, at, level, title, body)?;
        tx.execute(
            "UPDATE notifications SET category=?,condition=?,critical=? WHERE id=?",
            params![category, active, critical, n.id],
        )?;
        n
    };
    tx.commit()?;
    Ok((note, resolved_from))
}

fn resolve(db: &Connection, key: &str, now: i64) -> Result<()> {
    db.execute(
        "UPDATE notifications SET condition=NULL, updated=? WHERE condition=?",
        params![now, key],
    )?;
    Ok(())
}

pub(crate) async fn clear(state: &AppState, key: String) -> Result<()> {
    let now = state.now();
    let dispatched_key = format!("alert_dispatched:{key}");
    state
        .store
        .run(move |db| {
            resolve(db, &key, now)?;
            store::set_setting(db, &dispatched_key, None)?;
            Ok(())
        })
        .await
}

pub(crate) async fn migrate_condition(
    state: &AppState,
    old_key: &str,
    new_key: &str,
) -> Result<()> {
    if old_key == new_key {
        return Ok(());
    }
    let old_key = old_key.to_owned();
    let new_key = new_key.to_owned();
    state
        .store
        .run(move |db| {
            let tx = db.transaction()?;
            let old_row: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT id, coalesce(updated, at) FROM notifications WHERE condition=?",
                    [&old_key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((old_id, old_ts)) = old_row else {
                return Ok(());
            };
            let new_row: Option<(i64, i64)> = tx
                .query_row(
                    "SELECT id, coalesce(updated, at) FROM notifications WHERE condition=?",
                    [&new_key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            if let Some((new_id, new_ts)) = new_row {
                tx.execute(
                    "INSERT OR IGNORE INTO notification_state(account, item, dismissed)
                     SELECT account, ?1, dismissed FROM notification_state WHERE item=?2",
                    params![new_id, old_id],
                )?;
                if old_ts > new_ts {
                    tx.execute(
                        "UPDATE notifications SET updated=?1 WHERE id=?2",
                        params![old_ts, new_id],
                    )?;
                }
                tx.execute("DELETE FROM notifications WHERE id=?", [old_id])?;
            } else {
                tx.execute(
                    "UPDATE notifications SET condition=?1 WHERE id=?2",
                    params![&new_key, old_id],
                )?;
            }
            let old_disp = format!("alert_dispatched:{old_key}");
            let new_disp = format!("alert_dispatched:{new_key}");
            if let Some(old_d) = store::setting(&tx, &old_disp)?
                .and_then(|s| s.parse::<i64>().ok())
            {
                let new_d = store::setting(&tx, &new_disp)?
                    .and_then(|s| s.parse::<i64>().ok());
                if new_d.is_none_or(|n| old_d > n) {
                    store::set_setting(&tx, &new_disp, Some(&old_d.to_string()))?;
                }
                store::set_setting(&tx, &old_disp, None)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
}

pub(crate) async fn active(state: &AppState, key: &str) -> Result<bool> {
    let lookup = key.to_owned();
    state
        .store
        .run(move |db| {
            Ok(db
                .prepare("SELECT 1 FROM notifications WHERE condition=?")?
                .exists([lookup])?)
        })
        .await
}

pub(crate) async fn active_state(
    state: &AppState,
    key: &str,
) -> Result<Option<(String, String, String, i64)>> {
    let lookup = key.to_owned();
    state
        .store
        .run(move |db| {
            Ok(db
                .query_row(
                    "SELECT level, title, body, coalesce(updated, at) FROM notifications WHERE condition=?",
                    [lookup],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?)
        })
        .await
}

pub(crate) async fn reconcile_workloads(
    state: &AppState,
    apps: bool,
    vms: bool,
    present: std::collections::HashSet<String>,
) -> Result<()> {
    let now = state.now();
    state
        .store
        .run(move |db| {
            let mut stmt = db.prepare(
                "SELECT condition FROM notifications
            WHERE (?1 AND condition GLOB 'app:*') OR (?2 AND condition GLOB 'vm:*')",
            )?;
            let keys = stmt
                .query_map([apps, vms], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for key in keys {
                if !present.contains(&key) {
                    resolve(db, &key, now)?;
                }
            }
            Ok(())
        })
        .await
}

fn counts(db: &Connection, user: &SignedIn, now: i64) -> Result<Value> {
    let sql = format!(
        "{INBOX} SELECT count(*) FILTER(WHERE NOT seen),count(*) FILTER(WHERE pinned)
                     FROM inbox WHERE NOT hidden"
    );
    Ok(db.query_row(
        &sql,
        params![user.account.id, user.account.role == Role::Admin, now],
        |r| Ok(json!({"unread":r.get::<_,i64>(0)?,"pinned":r.get::<_,i64>(1)?})),
    )?)
}

async fn summary(State(state): State<AppState>, user: SignedIn) -> Result<Json<Value>> {
    let now = state.now();
    state
        .store
        .run(move |db| counts(db, &user, now))
        .await
        .map(Json)
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Filter {
    Active,
    All,
}
#[derive(Deserialize)]
struct Options {
    state: Option<Filter>,
    limit: Option<u32>,
}

async fn list(
    State(state): State<AppState>,
    user: SignedIn,
    Query(q): Query<Options>,
) -> Result<Json<Value>> {
    let now = state.now();
    state
        .store
        .run(move |db| page(db, &user, now, q))
        .await
        .map(Json)
}

fn page(db: &Connection, user: &SignedIn, now: i64, q: Options) -> Result<Value> {
    let totals = counts(db, user, now)?;
    let legacy = q.state.is_none() && q.limit.is_none();
    let sql = format!(
        "{INBOX}
    SELECT id,at,level,title,body,seen,category,condition IS NOT NULL,
           hidden,pinned,coalesce(updated,at),critical,condition
    FROM inbox WHERE ?4 OR NOT hidden
    ORDER BY CASE WHEN ?5 THEN 0 ELSE pinned END DESC,
             CASE WHEN ?5 THEN id ELSE coalesce(updated,at) END DESC, id DESC LIMIT ?6"
    );
    let mut stmt = db.prepare(&sql)?;
    let mut rows = stmt.query(params![
        user.account.id,
        user.account.role == Role::Admin,
        now,
        matches!(q.state, Some(Filter::All)),
        legacy,
        q.limit.unwrap_or(100).min(500)
    ])?;
    let mut items = Vec::new();
    while let Some(r) = rows.next()? {
        let id: i64 = r.get(0)?;
        let at: i64 = r.get(1)?;
        let level: String = r.get(2)?;
        let title: String = r.get(3)?;
        let body: String = r.get(4)?;
        let read: bool = r.get(5)?;
        if legacy {
            items.push(json!(Notification {
                id,
                at,
                level: store::level_from(&level),
                title,
                body,
                read
            }));
            continue;
        }
        let timestamp = |s| {
            jiff::Timestamp::from_second(s)
                .map(|t| t.to_string())
                .map_err(Error::internal)
        };
        let severity = if r.get::<_, bool>(11)? {
            "critical"
        } else if level == "warning" {
            "warning"
        } else {
            "info"
        };
        let condition: Option<String> = r.get(12)?;
        let missing_disk = condition
            .as_deref()
            .and_then(|c| c.strip_prefix("disk-missing:"));
        items.push(json!({
            "id": id.to_string(), "missing_disk": missing_disk, "title": title, "body": body, "read": read,
            "severity": severity, "category": r.get::<_,String>(6)?,
            "active": r.get::<_,bool>(7)?, "dismissed": r.get::<_,bool>(8)?,
            "pinned": r.get::<_,bool>(9)?, "created_at": timestamp(at)?,
            "updated_at": timestamp(r.get(10)?)?
        }));
    }
    Ok(if legacy {
        Value::Array(items)
    } else {
        json!({"unread":totals["unread"],"items":items})
    })
}

async fn mark(
    state: AppState,
    user: SignedIn,
    first: i64,
    last: i64,
    dismiss: bool,
) -> Result<StatusCode> {
    let now = state.now();
    let at = dismiss.then_some(now);
    let sql = format!(
        "{INBOX}
        INSERT INTO notification_state(account,item,dismissed)
        SELECT ?1,id,coalesce(dismissed,?4) FROM inbox WHERE id BETWEEN ?5 AND ?6
        ON CONFLICT(account,item) DO UPDATE SET dismissed=excluded.dismissed"
    );
    state
        .store
        .run(move |db| {
            let n = db.execute(
                &sql,
                params![
                    user.account.id,
                    user.account.role == Role::Admin,
                    now,
                    at,
                    first,
                    last
                ],
            )?;
            if n == 0 && first == last {
                return Err(Error::new(
                    StatusCode::NOT_FOUND,
                    "not-found",
                    "No such notification",
                ));
            }
            Ok(StatusCode::NO_CONTENT)
        })
        .await
}

async fn read(State(s): State<AppState>, u: SignedIn, Path(id): Path<i64>) -> Result<StatusCode> {
    mark(s, u, id, id, false).await
}
async fn dismiss(
    State(s): State<AppState>,
    u: SignedIn,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    mark(s, u, id, id, true).await
}
async fn read_all(State(s): State<AppState>, u: SignedIn) -> Result<StatusCode> {
    mark(s, u, 0, i64::MAX, false).await
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadRequest {
    up_to: i64,
}
async fn legacy_read(
    State(s): State<AppState>,
    u: SignedIn,
    Json(req): Json<ReadRequest>,
) -> Result<StatusCode> {
    mark(s, u, 0, req.up_to, false).await
}

async fn activity(
    State(state): State<AppState>,
    _: Admin,
    Query(q): Query<Options>,
) -> Result<Json<Vec<Value>>> {
    state
        .store
        .run(move |db| {
            let mut stmt =
                db.prepare("SELECT at,actor,action,outcome FROM audit ORDER BY id DESC LIMIT ?")?;
            let rows = stmt.query_map([q.limit.unwrap_or(10).min(100)], |r| {
                Ok(json!({
                    "at":r.get::<_,i64>(0)?,
                    "actor":r.get::<_,Option<String>>(1)?,
                    "action":r.get::<_,String>(2)?,
                    "outcome":r.get::<_,String>(3)?
                }))
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .map(Json)
}

#[tokio::test]
async fn retention_keeps_active_incidents_and_dismissal_expires_per_account() {
    let state = AppState::for_tests(None).0;
    state
        .store
        .run(|db| {
            let id = store::insert_account(db, "admin", Role::Admin, "", 1)?;
            let user = SignedIn {
                account: store::account_by_id(db, id)?.unwrap(),
                token_hash: [0; 32],
                csrf_token: String::new(),
            };
            let (incident, _) = record(
                db,
                1,
                "pools",
                Some("pool:data"),
                NotificationLevel::Error,
                "Degraded",
                "",
            )?;
            db.execute(
                "INSERT INTO notification_state VALUES(?,?,1)",
                params![id, incident.id],
            )?;
            for at in 2..510 {
                store::insert_notification(db, at, NotificationLevel::Info, "Routine", "")?;
            }
            assert_eq!(counts(db, &user, 86400)?, json!({"unread":499,"pinned":0}));
            assert_eq!(counts(db, &user, 86401)?, json!({"unread":500,"pinned":1}));
            Ok(())
        })
        .await
        .unwrap();
}
