//! The API's own durable state in SQLite: accounts, sessions, recovery codes
//! and the audit log. Secrets are stored only as hashes, except TOTP secrets,
//! which the server needs to verify codes; the database file is private to
//! the service user.

use std::path::Path;
use std::sync::{Arc, Mutex};

use enzimos_server_protocol::Role;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

const SCHEMA_VERSION: i64 = 3;

const SCHEMA: &str = "
CREATE TABLE accounts (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL CHECK (role IN ('admin', 'member')),
    password_hash TEXT NOT NULL,
    totp_secret BLOB,
    totp_pending BLOB,
    totp_last_step INTEGER NOT NULL DEFAULT 0,
    disabled INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE sessions (
    token_hash BLOB PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    csrf_token TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    client TEXT NOT NULL
);
CREATE TABLE recovery_codes (
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    code_hash BLOB NOT NULL,
    PRIMARY KEY (account_id, code_hash)
);
CREATE TABLE audit (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    actor TEXT,
    action TEXT NOT NULL,
    client TEXT NOT NULL,
    outcome TEXT NOT NULL
);
";

/// Changes from schema 1 to 2: notifications and the last disk health seen.
const SCHEMA_2: &str = "
CREATE TABLE notifications (
    id INTEGER PRIMARY KEY,
    at INTEGER NOT NULL,
    level TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    read INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE disk_health (
    disk_id TEXT PRIMARY KEY,
    health TEXT NOT NULL,
    notes TEXT NOT NULL
);
";

/// Changes from schema 2 to 3: a share password separate from the sign-in
/// password, and a small key-value table for one-off work.
const SCHEMA_3: &str = "
ALTER TABLE accounts ADD COLUMN share_password_at INTEGER;
CREATE TABLE settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
";

/// Set by the upgrade to schema 3: share logins made from sign-in passwords
/// must be cleared once the root service can be reached.
pub const CLEAR_SHARE_LOGINS: &str = "share-logins-to-clear";

/// An account row.
#[derive(Debug, Clone)]
pub struct AccountRow {
    pub id: i64,
    pub name: String,
    pub role: Role,
    pub password_hash: String,
    pub totp_secret: Option<Vec<u8>>,
    pub totp_pending: Option<Vec<u8>>,
    pub totp_last_step: i64,
    pub disabled: bool,
    /// When the share password was last set; `None` means no SMB access.
    pub share_password_at: Option<i64>,
}

/// A session row joined with its account.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub account: AccountRow,
    pub csrf_token: String,
    pub created_at: i64,
    pub last_seen: i64,
}

/// A shared handle to the database. Calls block; run them off the async
/// executor with [`Store::run`].
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Admin => "admin",
        Role::Member => "member",
    }
}

fn account_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountRow> {
    let role: String = row.get("role")?;
    Ok(AccountRow {
        id: row.get("id")?,
        name: row.get("name")?,
        role: if role == "admin" {
            Role::Admin
        } else {
            Role::Member
        },
        password_hash: row.get("password_hash")?,
        totp_secret: row.get("totp_secret")?,
        totp_pending: row.get("totp_pending")?,
        totp_last_step: row.get("totp_last_step")?,
        disabled: row.get::<_, i64>("disabled")? != 0,
        share_password_at: row.get("share_password_at")?,
    })
}

impl Store {
    /// Opens (creating if needed) the database at `path` with mode 0600.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| Error::internal(format_args!("{}: {e}", path.display())))?;
        }
        Self::init(conn)
    }

    /// An in-memory database for tests.
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;",
        )?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(Error::internal(format_args!(
                "database schema {version} is newer than this server ({SCHEMA_VERSION})"
            )));
        }
        // Each step runs in its own transaction, oldest first.
        let upgrade_3 = format!(
            "{SCHEMA_3} INSERT INTO settings (key, value) VALUES ('{CLEAR_SHARE_LOGINS}', '1');"
        );
        let steps: [(i64, &str); 3] = [(1, SCHEMA), (2, SCHEMA_2), (3, &upgrade_3)];
        for (to, sql) in steps {
            if version < to {
                // A fresh database has no share logins to clear.
                let sql = if version == 0 && to == 3 {
                    SCHEMA_3
                } else {
                    sql
                };
                conn.execute_batch(&format!("BEGIN; {sql} PRAGMA user_version = {to}; COMMIT;"))?;
            }
        }
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    /// Runs `f` with the connection on a blocking thread.
    pub async fn run<T, F>(&self, f: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    {
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = conn
                .lock()
                .map_err(|_| Error::internal("database lock poisoned"))?;
            f(&mut guard)
        })
        .await
        .map_err(Error::internal)?
    }
}

pub fn account_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row("SELECT COUNT(*) FROM accounts", [], |r| r.get(0))?)
}

pub fn account_by_name(conn: &Connection, name: &str) -> Result<Option<AccountRow>> {
    Ok(conn
        .query_row(
            "SELECT * FROM accounts WHERE name = ?1",
            [name],
            account_from_row,
        )
        .optional()?)
}

pub fn account_by_id(conn: &Connection, id: i64) -> Result<Option<AccountRow>> {
    Ok(conn
        .query_row(
            "SELECT * FROM accounts WHERE id = ?1",
            [id],
            account_from_row,
        )
        .optional()?)
}

pub fn insert_account(
    conn: &Connection,
    name: &str,
    role: Role,
    password_hash: &str,
    now: i64,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO accounts (name, role, password_hash, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![name, role_name(role), password_hash, now],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn set_share_password_at(conn: &Connection, id: i64, at: Option<i64>) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET share_password_at = ?2 WHERE id = ?1",
        params![id, at],
    )?;
    Ok(())
}

pub fn setting(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
            r.get(0)
        })
        .optional()?)
}

pub fn set_setting(conn: &Connection, key: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(v) => conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, v],
        )?,
        None => conn.execute("DELETE FROM settings WHERE key = ?1", [key])?,
    };
    Ok(())
}

/// Every account, by name.
pub fn accounts(conn: &Connection) -> Result<Vec<AccountRow>> {
    let mut stmt = conn.prepare("SELECT * FROM accounts ORDER BY name")?;
    let rows = stmt.query_map([], account_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Removes an account with its sessions and recovery codes.
pub fn delete_account(conn: &Connection, id: i64) -> Result<()> {
    conn.execute("DELETE FROM accounts WHERE id = ?1", [id])?;
    Ok(())
}

pub fn admin_count(conn: &Connection) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM accounts WHERE role = 'admin' AND disabled = 0",
        [],
        |r| r.get(0),
    )?)
}

pub fn set_password(conn: &Connection, id: i64, password_hash: &str) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET password_hash = ?2 WHERE id = ?1",
        params![id, password_hash],
    )?;
    Ok(())
}

pub fn set_totp_pending(conn: &Connection, id: i64, secret: Option<&[u8]>) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET totp_pending = ?2 WHERE id = ?1",
        params![id, secret],
    )?;
    Ok(())
}

/// Makes the pending secret the active one and replaces the recovery codes.
pub fn enable_totp(
    conn: &mut Connection,
    id: i64,
    step: i64,
    code_hashes: &[[u8; 32]],
) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE accounts SET totp_secret = totp_pending, totp_pending = NULL, totp_last_step = ?2 WHERE id = ?1",
        params![id, step],
    )?;
    tx.execute("DELETE FROM recovery_codes WHERE account_id = ?1", [id])?;
    for hash in code_hashes {
        tx.execute(
            "INSERT INTO recovery_codes (account_id, code_hash) VALUES (?1, ?2)",
            params![id, &hash[..]],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn disable_totp(conn: &mut Connection, id: i64) -> Result<()> {
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE accounts SET totp_secret = NULL, totp_pending = NULL, totp_last_step = 0 WHERE id = ?1",
        [id],
    )?;
    tx.execute("DELETE FROM recovery_codes WHERE account_id = ?1", [id])?;
    tx.commit()?;
    Ok(())
}

/// Records `step` as used if it is newer than the last used step. Returns
/// false for a replayed or older code.
pub fn claim_totp_step(conn: &Connection, id: i64, step: i64) -> Result<bool> {
    let changed = conn.execute(
        "UPDATE accounts SET totp_last_step = ?2 WHERE id = ?1 AND totp_last_step < ?2",
        params![id, step],
    )?;
    Ok(changed == 1)
}

/// Consumes a recovery code. Returns false when it does not exist.
pub fn consume_recovery_code(conn: &Connection, id: i64, code_hash: &[u8; 32]) -> Result<bool> {
    let changed = conn.execute(
        "DELETE FROM recovery_codes WHERE account_id = ?1 AND code_hash = ?2",
        params![id, &code_hash[..]],
    )?;
    Ok(changed == 1)
}

pub fn insert_session(
    conn: &Connection,
    token_hash: &[u8; 32],
    account_id: i64,
    csrf_token: &str,
    now: i64,
    client: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO sessions (token_hash, account_id, csrf_token, created_at, last_seen, client)
         VALUES (?1, ?2, ?3, ?4, ?4, ?5)",
        params![&token_hash[..], account_id, csrf_token, now, client],
    )?;
    Ok(())
}

pub fn session(conn: &Connection, token_hash: &[u8; 32]) -> Result<Option<SessionRow>> {
    let row = conn
        .query_row(
            "SELECT s.csrf_token, s.created_at, s.last_seen, s.account_id FROM sessions s WHERE s.token_hash = ?1",
            [&token_hash[..]],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, i64>(3)?)),
        )
        .optional()?;
    let Some((csrf_token, created_at, last_seen, account_id)) = row else {
        return Ok(None);
    };
    let Some(account) = account_by_id(conn, account_id)? else {
        return Ok(None);
    };
    Ok(Some(SessionRow {
        account,
        csrf_token,
        created_at,
        last_seen,
    }))
}

pub fn touch_session(conn: &Connection, token_hash: &[u8; 32], now: i64) -> Result<()> {
    conn.execute(
        "UPDATE sessions SET last_seen = ?2 WHERE token_hash = ?1",
        params![&token_hash[..], now],
    )?;
    Ok(())
}

pub fn delete_session(conn: &Connection, token_hash: &[u8; 32]) -> Result<()> {
    conn.execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        [&token_hash[..]],
    )?;
    Ok(())
}

/// Ends every session of an account except `keep`.
pub fn delete_other_sessions(conn: &Connection, account_id: i64, keep: &[u8; 32]) -> Result<()> {
    conn.execute(
        "DELETE FROM sessions WHERE account_id = ?1 AND token_hash != ?2",
        params![account_id, &keep[..]],
    )?;
    Ok(())
}

/// Removes sessions idle since `idle_before` or created before `created_before`.
pub fn expire_sessions(conn: &Connection, idle_before: i64, created_before: i64) -> Result<usize> {
    Ok(conn.execute(
        "DELETE FROM sessions WHERE last_seen < ?1 OR created_at < ?2",
        params![idle_before, created_before],
    )?)
}

pub fn audit(
    conn: &Connection,
    now: i64,
    actor: Option<&str>,
    action: &str,
    client: &str,
    outcome: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO audit (at, actor, action, client, outcome) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![now, actor, action, client, outcome],
    )?;
    Ok(())
}

/// Every audit entry's action and outcome, oldest first.
pub fn audit_actions(conn: &Connection) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT action, outcome FROM audit ORDER BY id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

use enzimos_server_protocol::{Notification, NotificationLevel};

fn level_name(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::Info => "info",
        NotificationLevel::Success => "success",
        NotificationLevel::Warning => "warning",
        NotificationLevel::Error => "error",
    }
}

fn level_from(name: &str) -> NotificationLevel {
    match name {
        "success" => NotificationLevel::Success,
        "warning" => NotificationLevel::Warning,
        "error" => NotificationLevel::Error,
        _ => NotificationLevel::Info,
    }
}

/// Notifications kept; older ones are removed as new ones arrive.
const NOTIFICATIONS_KEPT: i64 = 500;

pub fn insert_notification(
    conn: &Connection,
    at: i64,
    level: NotificationLevel,
    title: &str,
    body: &str,
) -> Result<Notification> {
    conn.execute(
        "INSERT INTO notifications (at, level, title, body) VALUES (?1, ?2, ?3, ?4)",
        params![at, level_name(level), title, body],
    )?;
    let id = conn.last_insert_rowid();
    conn.execute(
        "DELETE FROM notifications WHERE id <= ?1",
        [id - NOTIFICATIONS_KEPT],
    )?;
    Ok(Notification {
        id,
        at,
        level,
        title: title.into(),
        body: body.into(),
        read: false,
    })
}

/// The newest notifications first.
pub fn notifications(conn: &Connection, limit: i64) -> Result<Vec<Notification>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, level, title, body, read FROM notifications ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt.query_map([limit], |r| {
        Ok(Notification {
            id: r.get(0)?,
            at: r.get(1)?,
            level: level_from(&r.get::<_, String>(2)?),
            title: r.get(3)?,
            body: r.get(4)?,
            read: r.get::<_, i64>(5)? != 0,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Marks notifications up to and including `up_to` as read.
pub fn mark_read(conn: &Connection, up_to: i64) -> Result<()> {
    conn.execute("UPDATE notifications SET read = 1 WHERE id <= ?1", [up_to])?;
    Ok(())
}

/// The health last recorded for a disk, and its notes.
pub fn disk_health(conn: &Connection, disk_id: &str) -> Result<Option<(String, String)>> {
    Ok(conn
        .query_row(
            "SELECT health, notes FROM disk_health WHERE disk_id = ?1",
            [disk_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?)
}

pub fn set_disk_health(conn: &Connection, disk_id: &str, health: &str, notes: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO disk_health (disk_id, health, notes) VALUES (?1, ?2, ?3)
         ON CONFLICT(disk_id) DO UPDATE SET health = excluded.health, notes = excluded.notes",
        params![disk_id, health, notes],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database from the first schema gains the new tables and keeps its accounts.
    #[test]
    fn migrates_schema_1() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = 1; COMMIT;"))
                .unwrap();
            insert_account(&conn, "anna", Role::Admin, "hash", 0).unwrap();
        }
        let store = Store::open(&path).unwrap();
        let conn = store.conn.lock().unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
        let anna = account_by_name(&conn, "anna").unwrap().unwrap();
        assert_eq!(anna.share_password_at, None);
        insert_notification(&conn, 1, NotificationLevel::Info, "t", "b").unwrap();
        // Share logins from before schema 3 used sign-in passwords.
        assert_eq!(
            setting(&conn, CLEAR_SHARE_LOGINS).unwrap().as_deref(),
            Some("1")
        );
    }

    #[test]
    fn a_fresh_database_has_no_share_logins_to_clear() {
        let store = Store::in_memory().unwrap();
        let conn = store.conn.lock().unwrap();
        assert_eq!(setting(&conn, CLEAR_SHARE_LOGINS).unwrap(), None);
        let id = insert_account(&conn, "anna", Role::Admin, "hash", 0).unwrap();
        set_share_password_at(&conn, id, Some(5)).unwrap();
        assert_eq!(
            account_by_id(&conn, id).unwrap().unwrap().share_password_at,
            Some(5)
        );
    }
}
