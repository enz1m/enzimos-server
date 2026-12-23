//! The API's own durable state in SQLite: accounts, sessions, recovery codes
//! and the audit log. Secrets are stored only as hashes, except TOTP secrets,
//! which the server needs to verify codes; the database file is private to
//! the service user.

use std::path::Path;
use std::sync::{Arc, Mutex};

use enzimos_server_protocol::Role;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::{Error, Result};

const SCHEMA_VERSION: i64 = 16;

const SCHEMA: &str = "
CREATE TABLE accounts (
    uid128 TEXT NOT NULL UNIQUE CHECK(length(uid128) = 32 AND uid128 NOT GLOB '*[^0-9a-f]*'),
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

/// Changes from schema 3 to 4: paired devices, and the share password kept
/// sealed so paired devices can receive it.
const SCHEMA_4: &str = "
ALTER TABLE accounts ADD COLUMN share_password_sealed BLOB;
CREATE TABLE devices (
    id TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    features TEXT NOT NULL,
    cert_sha256 BLOB NOT NULL UNIQUE,
    paired_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL DEFAULT 0,
    cleanup_until INTEGER NOT NULL DEFAULT 0,
    quota_bytes INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE repositories (
    id TEXT PRIMARY KEY,
    account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    device_name TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
";

/// Linked servers. `device_id` is the other server's device row here, so
/// removing that device also removes the link. `paired` holds this server's
/// certificate and key there, sealed.
const SCHEMA_5: &str = "
CREATE TABLE peers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE,
    device_id TEXT NOT NULL UNIQUE REFERENCES devices(id) ON DELETE CASCADE,
    linked_at INTEGER NOT NULL,
    linked_by TEXT NOT NULL,
    paired_sealed BLOB NOT NULL,
    last_seen INTEGER NOT NULL DEFAULT 0
);
";

/// Set by the upgrade to schema 3: share logins made from sign-in passwords
/// must be cleared once the root service can be reached.
pub const CLEAR_SHARE_LOGINS: &str = "share-logins-to-clear";

/// Prefix of the entries naming a deleted account whose share login may
/// still exist.
const REMOVE_SHARE_LOGIN: &str = "share-login-to-remove:";

/// An account row.
#[derive(Debug, Clone)]
pub struct AccountRow {
    pub uid128: String,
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
    /// The share password sealed with the server's key, for paired devices.
    pub share_password_sealed: Option<Vec<u8>>,
}

/// A session row joined with its account.
#[derive(Debug, Clone)]
pub struct SessionRow {
    pub federated: bool,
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
        uid128: row.get("uid128")?,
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
        share_password_sealed: row.get("share_password_sealed")?,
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
        // Older installations cannot safely acquire grant identities by name.
        // An interrupted fresh setup already has uid128 from the first step.
        if version != 0 && !conn.column_exists(None, "accounts", "uid128")? {
            return Err(Error::internal(
                "account identities require a fresh installation",
            ));
        }
        // Each step runs in its own transaction, oldest first.
        let upgrade_3 = format!(
            "{SCHEMA_3} INSERT INTO settings (key, value) VALUES ('{CLEAR_SHARE_LOGINS}', '1');"
        );
        let steps: [(i64, &str); 16] = [
            (1, SCHEMA),
            (2, SCHEMA_2),
            (3, &upgrade_3),
            (4, SCHEMA_4),
            (5, SCHEMA_5),
            (6, crate::alerts::SCHEMA),
            (
                7,
                "CREATE TRIGGER immutable_uid BEFORE UPDATE OF uid128 ON accounts BEGIN SELECT RAISE(ABORT, 'immutable account identity'); END;",
            ),
            (8, crate::auth::ACCESS_SCHEMA),
            (9, crate::inbox::SCHEMA),
            (
                10,
                "CREATE TABLE ai_usage (device_id TEXT NOT NULL, day INTEGER NOT NULL, count INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (device_id, day));",
            ),
            (
                11,
                "ALTER TABLE devices ADD COLUMN ai_blocked INTEGER NOT NULL DEFAULT 0;",
            ),
            (12, crate::agents::SCHEMA),
            // Failed sign-ins held whatever was typed as the name, which can be
            // a password.
            (
                13,
                "ALTER TABLE audit ADD COLUMN agent TEXT;
                 UPDATE audit SET actor = NULL WHERE outcome = 'wrong-password'
                 AND NOT EXISTS (SELECT 1 FROM accounts WHERE name = actor);",
            ),
            (14, "ALTER TABLE audit ADD COLUMN detail TEXT;"),
            (15, crate::agents::CHANGES_SCHEMA),
            (
                16,
                "ALTER TABLE agent_changes ADD COLUMN needs TEXT NOT NULL DEFAULT 'everyday';",
            ),
        ];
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

pub fn new_account_uid() -> String {
    data_encoding::HEXLOWER.encode(&crate::random::bytes::<16>())
}

pub fn insert_account(
    conn: &Connection,
    name: &str,
    role: Role,
    password_hash: &str,
    now: i64,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO accounts (name, role, password_hash, created_at, uid128) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![name, role_name(role), password_hash, now, new_account_uid()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn set_share_password_at(
    conn: &Connection,
    id: i64,
    at: Option<i64>,
    sealed: Option<&[u8]>,
) -> Result<()> {
    conn.execute(
        "UPDATE accounts SET share_password_at = ?2, share_password_sealed = ?3 WHERE id = ?1",
        params![id, at, sealed],
    )?;
    Ok(())
}

/// A paired device row.
#[derive(Debug, Clone)]
pub struct DeviceRow {
    pub id: String,
    pub account_id: i64,
    pub account: String,
    pub name: String,
    pub features: Vec<enzimos_server_protocol::DeviceFeature>,
    pub cert_sha256: Vec<u8>,
    pub paired_at: i64,
    pub last_seen: i64,
    pub cleanup_until: i64,
    pub quota_bytes: i64,
    /// An administrator turned Local AI off for this device.
    pub ai_blocked: bool,
}

impl DeviceRow {
    pub fn is_linked_server(&self) -> bool {
        self.features == [enzimos_server_protocol::DeviceFeature::Peer]
    }
}

fn device_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeviceRow> {
    let features: String = row.get("features")?;
    Ok(DeviceRow {
        id: row.get("id")?,
        account_id: row.get("account_id")?,
        account: row.get("account")?,
        name: row.get("name")?,
        features: features
            .split(',')
            .filter_map(enzimos_server_protocol::DeviceFeature::parse)
            .collect(),
        cert_sha256: row.get("cert_sha256")?,
        paired_at: row.get("paired_at")?,
        last_seen: row.get("last_seen")?,
        cleanup_until: row.get("cleanup_until")?,
        quota_bytes: row.get("quota_bytes")?,
        ai_blocked: row.get("ai_blocked")?,
    })
}

const DEVICE_SELECT: &str = "SELECT devices.*, accounts.name AS account FROM devices JOIN accounts ON accounts.id = devices.account_id";

pub fn insert_device(conn: &Connection, device: &DeviceRow) -> Result<()> {
    let features: Vec<&str> = device.features.iter().map(|f| f.as_str()).collect();
    conn.execute(
        "INSERT INTO devices (id, account_id, name, features, cert_sha256, paired_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            device.id,
            device.account_id,
            device.name,
            features.join(","),
            device.cert_sha256,
            device.paired_at
        ],
    )?;
    Ok(())
}

/// Every paired device, newest first; only `account`'s when given.
pub fn devices(conn: &Connection, account: Option<i64>) -> Result<Vec<DeviceRow>> {
    let mut stmt = conn.prepare(&format!(
        "{DEVICE_SELECT} WHERE ?1 IS NULL OR devices.account_id = ?1 ORDER BY paired_at DESC"
    ))?;
    let rows = stmt.query_map([account], device_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn device(conn: &Connection, id: &str) -> Result<Option<DeviceRow>> {
    Ok(conn
        .query_row(
            &format!("{DEVICE_SELECT} WHERE devices.id = ?1"),
            [id],
            device_from_row,
        )
        .optional()?)
}

pub fn device_by_certificate(conn: &Connection, sha256: &[u8]) -> Result<Option<DeviceRow>> {
    Ok(conn
        .query_row(
            &format!("{DEVICE_SELECT} WHERE devices.cert_sha256 = ?1"),
            [sha256],
            device_from_row,
        )
        .optional()?)
}

pub fn touch_device(conn: &Connection, id: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE devices SET last_seen = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

pub fn set_device_cleanup(conn: &Connection, id: &str, until: i64) -> Result<()> {
    conn.execute(
        "UPDATE devices SET cleanup_until = ?2 WHERE id = ?1",
        params![id, until],
    )?;
    Ok(())
}

pub fn set_device_features(
    conn: &Connection,
    id: &str,
    features: &[enzimos_server_protocol::DeviceFeature],
) -> Result<()> {
    let names: Vec<&str> = features.iter().map(|f| f.as_str()).collect();
    conn.execute(
        "UPDATE devices SET features = ?2 WHERE id = ?1",
        params![id, names.join(",")],
    )?;
    Ok(())
}

pub fn set_device_ai_blocked(conn: &Connection, id: &str, blocked: bool) -> Result<()> {
    conn.execute(
        "UPDATE devices SET ai_blocked = ?2 WHERE id = ?1",
        params![id, blocked],
    )?;
    Ok(())
}

pub fn set_device_quota(conn: &Connection, id: &str, bytes: i64) -> Result<()> {
    conn.execute(
        "UPDATE devices SET quota_bytes = ?2 WHERE id = ?1",
        params![id, bytes],
    )?;
    Ok(())
}

/// Records one AI request for `device_id` on UTC `day` (counts only, never content).
pub fn record_ai_usage(conn: &Connection, device_id: &str, day: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO ai_usage (device_id, day, count) VALUES (?1, ?2, 1)
         ON CONFLICT(device_id, day) DO UPDATE SET count = count + 1",
        params![device_id, day],
    )?;
    Ok(())
}

/// Returns `(today, last_7_days, total)` request counts per device id.
pub fn ai_usage_summary(
    conn: &Connection,
    today: i64,
) -> Result<std::collections::HashMap<String, (u64, u64, u64)>> {
    let mut stmt = conn.prepare(
        "SELECT device_id,
                SUM(CASE WHEN day = ?1 THEN count ELSE 0 END),
                SUM(CASE WHEN day >= ?2 THEN count ELSE 0 END),
                SUM(count)
         FROM ai_usage
         GROUP BY device_id",
    )?;
    let rows = stmt.query_map(params![today, today - 6], |r| {
        Ok((
            r.get::<_, String>(0)?,
            (
                r.get::<_, i64>(1)?.max(0) as u64,
                r.get::<_, i64>(2)?.max(0) as u64,
                r.get::<_, i64>(3)?.max(0) as u64,
            ),
        ))
    })?;
    let mut out = std::collections::HashMap::new();
    for row in rows {
        let (id, counts) = row?;
        out.insert(id, counts);
    }
    Ok(out)
}

/// A backup repository. It outlives the device that made it, so another
/// device of the same account can restore from it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryRow {
    pub id: String,
    pub account_id: i64,
    pub device_name: String,
    pub created_at: i64,
}

pub fn ensure_repository(conn: &Connection, row: &RepositoryRow) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO repositories (id, account_id, device_name, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![row.id, row.account_id, row.device_name, row.created_at],
    )?;
    Ok(())
}

pub fn repository(conn: &Connection, id: &str) -> Result<Option<RepositoryRow>> {
    Ok(conn
        .query_row(
            "SELECT id, account_id, device_name, created_at FROM repositories WHERE id = ?1",
            [id],
            |r| {
                Ok(RepositoryRow {
                    id: r.get(0)?,
                    account_id: r.get(1)?,
                    device_name: r.get(2)?,
                    created_at: r.get(3)?,
                })
            },
        )
        .optional()?)
}

/// The account's repositories, newest first.
pub fn repositories(conn: &Connection, account_id: i64) -> Result<Vec<RepositoryRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, account_id, device_name, created_at FROM repositories WHERE account_id = ?1 ORDER BY created_at DESC",
    )?;
    let rows = stmt.query_map([account_id], |r| {
        Ok(RepositoryRow {
            id: r.get(0)?,
            account_id: r.get(1)?,
            device_name: r.get(2)?,
            created_at: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Forgets a device; its certificate stops working at once.
pub fn delete_device(conn: &Connection, id: &str) -> Result<bool> {
    Ok(conn.execute("DELETE FROM devices WHERE id = ?1", [id])? > 0)
}

/// A linked server.
#[derive(Debug, Clone)]
pub struct PeerRow {
    pub id: String,
    pub name: String,
    pub device_id: String,
    pub linked_at: i64,
    pub linked_by: String,
    pub paired_sealed: Vec<u8>,
    /// When it last answered, Unix seconds; 0 before it ever did.
    pub last_seen: i64,
}

fn peer_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<PeerRow> {
    Ok(PeerRow {
        id: row.get("id")?,
        name: row.get("name")?,
        device_id: row.get("device_id")?,
        linked_at: row.get("linked_at")?,
        linked_by: row.get("linked_by")?,
        paired_sealed: row.get("paired_sealed")?,
        last_seen: row.get("last_seen")?,
    })
}

pub fn touch_peer(conn: &Connection, id: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE peers SET last_seen = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

pub fn insert_peer(conn: &Connection, peer: &PeerRow) -> Result<()> {
    conn.execute(
        "INSERT INTO peers (id, name, device_id, linked_at, linked_by, paired_sealed)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        rusqlite::params![
            peer.id,
            peer.name,
            peer.device_id,
            peer.linked_at,
            peer.linked_by,
            peer.paired_sealed
        ],
    )?;
    Ok(())
}

pub fn peers(conn: &Connection) -> Result<Vec<PeerRow>> {
    let mut stmt = conn.prepare("SELECT * FROM peers ORDER BY name")?;
    let rows = stmt.query_map([], peer_from_row)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn peer(conn: &Connection, id: &str) -> Result<Option<PeerRow>> {
    Ok(conn
        .query_row("SELECT * FROM peers WHERE id = ?1", [id], peer_from_row)
        .optional()?)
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
/// Records whether the share login of a deleted account still has to go.
pub fn set_login_removal(conn: &Connection, name: &str, pending: bool) -> Result<()> {
    let key = format!("{REMOVE_SHARE_LOGIN}{name}");
    set_setting(conn, &key, pending.then_some("1"))
}

pub fn login_removals(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT substr(key, length(?1) + 1) FROM settings
         WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
    )?;
    let names = stmt.query_map([REMOVE_SHARE_LOGIN], |r| r.get(0))?;
    Ok(names.collect::<rusqlite::Result<_>>()?)
}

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
    clear_totp(&tx, id)?;
    tx.commit()?;
    Ok(())
}

/// [`disable_totp`] as part of a larger transaction.
pub fn clear_totp(tx: &Connection, id: i64) -> Result<()> {
    tx.execute(
        "UPDATE accounts SET totp_secret = NULL, totp_pending = NULL, totp_last_step = 0 WHERE id = ?1",
        [id],
    )?;
    tx.execute("DELETE FROM recovery_codes WHERE account_id = ?1", [id])?;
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
            "SELECT s.csrf_token, s.created_at, s.last_seen, s.account_id, s.oidc_role
             FROM sessions s WHERE s.token_hash = ?1",
            [&token_hash[..]],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()?;
    let Some((csrf_token, created_at, last_seen, account_id, oidc_role)) = row else {
        return Ok(None);
    };
    let Some(mut account) = account_by_id(conn, account_id)? else {
        return Ok(None);
    };
    if let Some(role) = &oidc_role {
        account.role = if role == "admin" {
            Role::Admin
        } else {
            Role::Member
        };
    }
    Ok(Some(SessionRow {
        federated: oidc_role.is_some(),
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

/// Returns every session token hash currently belonging to `account_id`.
pub fn session_hashes_for_account(conn: &Connection, account_id: i64) -> Result<Vec<[u8; 32]>> {
    let mut stmt = conn.prepare("SELECT token_hash FROM sessions WHERE account_id = ?1")?;
    let rows = stmt.query_map([account_id], |r| r.get::<_, Vec<u8>>(0))?;
    let mut out = Vec::new();
    for row in rows {
        if let Ok(arr) = <[u8; 32]>::try_from(row?) {
            out.push(arr);
        }
    }
    Ok(out)
}

/// Ends every session of an account except `keep`, returning the deleted token hashes.
pub fn delete_other_sessions(
    conn: &Connection,
    account_id: i64,
    keep: &[u8; 32],
) -> Result<Vec<[u8; 32]>> {
    let mut stmt =
        conn.prepare("SELECT token_hash FROM sessions WHERE account_id = ?1 AND token_hash != ?2")?;
    let rows = stmt.query_map(params![account_id, &keep[..]], |r| r.get::<_, Vec<u8>>(0))?;
    let mut deleted = Vec::new();
    for row in rows {
        if let Ok(arr) = <[u8; 32]>::try_from(row?) {
            deleted.push(arr);
        }
    }
    conn.execute(
        "DELETE FROM sessions WHERE account_id = ?1 AND token_hash != ?2",
        params![account_id, &keep[..]],
    )?;
    Ok(deleted)
}

/// Removes sessions idle since `idle_before` or created before `created_before`,
/// returning the deleted token hashes.
pub fn expire_sessions(
    conn: &Connection,
    idle_before: i64,
    created_before: i64,
) -> Result<Vec<[u8; 32]>> {
    let mut stmt =
        conn.prepare("SELECT token_hash FROM sessions WHERE last_seen < ?1 OR created_at < ?2")?;
    let rows = stmt.query_map(params![idle_before, created_before], |r| {
        r.get::<_, Vec<u8>>(0)
    })?;
    let mut deleted = Vec::new();
    for row in rows {
        if let Ok(arr) = <[u8; 32]>::try_from(row?) {
            deleted.push(arr);
        }
    }
    conn.execute(
        "DELETE FROM sessions WHERE last_seen < ?1 OR created_at < ?2",
        params![idle_before, created_before],
    )?;
    Ok(deleted)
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

/// What an agent did, or a person did about it, with the agent's name.
pub fn audit_agent(
    conn: &Connection,
    now: i64,
    actor: &str,
    agent: &str,
    action: &str,
    client: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO audit (at, actor, agent, action, client, outcome) VALUES (?1, ?2, ?3, ?4, ?5, 'ok')",
        params![now, actor, agent, action, client],
    )?;
    Ok(())
}

/// A change an agent asked for.
#[derive(Clone)]
pub(crate) struct AgentChange {
    pub actor: String,
    pub agent: String,
    pub action: String,
    /// What to which: a word and a name, such as `stop Immich`.
    pub detail: String,
    pub client: String,
    pub outcome: &'static str,
}

pub(crate) fn audit_agent_change(conn: &Connection, now: i64, change: &AgentChange) -> Result<()> {
    conn.execute(
        "INSERT INTO audit (at, actor, agent, action, detail, client, outcome)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            now,
            change.actor,
            change.agent,
            change.action,
            change.detail,
            change.client,
            change.outcome
        ],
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

pub(crate) fn level_name(level: NotificationLevel) -> &'static str {
    match level {
        NotificationLevel::Info => "info",
        NotificationLevel::Success => "success",
        NotificationLevel::Warning => "warning",
        NotificationLevel::Error => "error",
    }
}

pub(crate) fn level_from(name: &str) -> NotificationLevel {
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
        "DELETE FROM notifications WHERE id IN (
            SELECT id FROM notifications WHERE id != ?1
            ORDER BY (condition IS NOT NULL AND critical) DESC, condition IS NOT NULL DESC, id DESC LIMIT -1 OFFSET ?2
        )",
        params![id,NOTIFICATIONS_KEPT-1],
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

    #[test]
    fn old_accounts_are_never_backfilled() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE accounts (id INTEGER PRIMARY KEY, name TEXT); PRAGMA user_version=6;",
        )
        .unwrap();
        assert!(Store::init(c).is_err());
    }

    #[test]
    fn reused_name_and_row_id_get_a_new_identity() {
        let store = Store::in_memory().unwrap();
        let db = store.conn.lock().unwrap();
        let create = || insert_account(&db, "anna", Role::Member, "hash", 0).unwrap();
        let id = create();
        let first = account_by_id(&db, id).unwrap().unwrap().uid128;
        assert!(
            db.execute("UPDATE accounts SET uid128=?1", [new_account_uid()])
                .is_err()
        );
        delete_account(&db, id).unwrap();
        assert_eq!(create(), id);
        let second = account_by_id(&db, id).unwrap().unwrap().uid128;
        assert_ne!(first, second);
        assert_eq!(second.len(), 32);
    }

    #[tokio::test]
    async fn migration_preserves_error_history_and_rechecks_existing_faults() {
        use crate::{AppState, dashboard, system::FixedSystem};
        use serde_json::json;
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(&format!(
            "{SCHEMA}{SCHEMA_2}{SCHEMA_3} PRAGMA user_version=3;
            INSERT INTO notifications(at,level,title,body) VALUES(1,'error','Failed','');"
        ))
        .unwrap();
        set_disk_health(&db, "pool:data", "degraded", "").unwrap();
        set_disk_health(&db, "disk1", "failing", "").unwrap();
        set_setting(&db, "temperature:disk1", Some("critical")).unwrap();
        let system = FixedSystem::default().with(
            "storage",
            json!({
                "disks":[],"shares":[],"imports":[],
                "pools":[{"name":"data","kind":"zfs","layout":"mirror","health":"degraded",
                          "sizeBytes":1,"usedBytes":0,"path":"","disks":[],"datasets":[]}]
            }),
        );
        let mut state = AppState::for_tests(None).0.with_system(system);
        state.store = Store::init(db).unwrap();
        for _ in 0..2 {
            dashboard::check_pools(&state).await.unwrap();
        }
        state
            .store
            .run(|db| {
                assert_eq!(disk_health(db, "disk1")?, None);
                assert_eq!(setting(db, "temperature:disk1")?, None);
                let mut rows =
                    db.prepare("SELECT critical,condition FROM notifications ORDER BY id")?;
                let items = rows
                    .query_map([], |r| {
                        Ok((r.get::<_, bool>(0)?, r.get::<_, Option<String>>(1)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                assert_eq!(items, [(true, None), (true, Some("pool:data".into()))]);
                Ok(())
            })
            .await
            .unwrap();
    }

    /// A fresh setup interrupted after the first schema can finish.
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
}
