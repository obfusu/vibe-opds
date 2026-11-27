use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    username    TEXT NOT NULL UNIQUE,
    auth_key    TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    last_seen   INTEGER
);

CREATE TABLE IF NOT EXISTS progress (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id     INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    document    TEXT NOT NULL,
    progress    TEXT NOT NULL,
    percentage  REAL NOT NULL,
    device      TEXT NOT NULL,
    device_id   TEXT,
    title       TEXT,
    authors     TEXT,
    filename    TEXT,
    timestamp   INTEGER NOT NULL,
    UNIQUE (user_id, document)
);

CREATE INDEX IF NOT EXISTS idx_progress_user ON progress(user_id);
CREATE INDEX IF NOT EXISTS idx_progress_timestamp ON progress(timestamp DESC);
PRAGMA user_version = 1;
"#;

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub auth_key: String,
    pub created_at: i64,
    pub last_seen: Option<i64>,
}

#[derive(Debug)]
pub struct ProgressInput<'a> {
    pub document: &'a str,
    pub progress: &'a str,
    pub percentage: f64,
    pub device: &'a str,
    pub device_id: Option<&'a str>,
    pub title: Option<&'a str>,
    pub authors: Option<&'a str>,
    pub filename: Option<&'a str>,
}

#[derive(Debug, Clone)]
pub struct ProgressRecord {
    pub document: String,
    pub progress: String,
    pub percentage: f64,
    pub device: String,
    pub device_id: Option<String>,
    pub timestamp: i64,
}

#[derive(Debug, Clone)]
pub struct UserSummary {
    pub id: i64,
    pub username: String,
    pub last_seen: Option<i64>,
    pub documents: i64,
    pub last_sync: Option<i64>,
}

#[derive(Debug, Clone)]
pub struct RecentSync {
    pub user_id: i64,
    pub username: String,
    pub document: String,
    pub progress: String,
    pub percentage: f64,
    pub device: String,
    pub title: Option<String>,
    pub filename: Option<String>,
    pub timestamp: i64,
}

#[derive(Debug, Clone)]
pub struct UserDocument {
    pub document: String,
    pub progress: String,
    pub percentage: f64,
    pub device: String,
    pub device_id: Option<String>,
    pub title: Option<String>,
    pub filename: Option<String>,
    pub timestamp: i64,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Stats {
    pub users: i64,
    pub documents: i64,
    pub active_24h: i64,
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)
}

pub fn get_user_by_name(conn: &Connection, username: &str) -> rusqlite::Result<Option<User>> {
    conn.query_row(
        "SELECT id, username, auth_key, created_at, last_seen
           FROM users WHERE username = ?1",
        params![username],
        map_user,
    )
    .optional()
}

pub fn get_user_by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<User>> {
    conn.query_row(
        "SELECT id, username, auth_key, created_at, last_seen
           FROM users WHERE id = ?1",
        params![id],
        map_user,
    )
    .optional()
}

fn map_user(row: &rusqlite::Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        auth_key: row.get(2)?,
        created_at: row.get(3)?,
        last_seen: row.get(4)?,
    })
}

/// Returns `false` when the username is already taken.
pub fn create_user(
    conn: &Connection,
    username: &str,
    auth_key: &str,
    created_at: i64,
) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO users (username, auth_key, created_at)
         VALUES (?1, ?2, ?3)",
        params![username, auth_key, created_at],
    )?;
    Ok(changed == 1)
}

pub fn touch_user(conn: &Connection, id: i64, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET last_seen = ?2 WHERE id = ?1",
        params![id, now],
    )?;
    Ok(())
}

pub fn update_password(conn: &Connection, id: i64, auth_key: &str) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET auth_key = ?2 WHERE id = ?1",
        params![id, auth_key],
    )?;
    Ok(())
}

pub fn delete_user(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    let changed = conn.execute("DELETE FROM users WHERE id = ?1", params![id])?;
    Ok(changed == 1)
}

pub fn upsert_progress(
    conn: &Connection,
    user_id: i64,
    input: &ProgressInput<'_>,
    timestamp: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO progress
             (user_id, document, progress, percentage, device, device_id,
              title, authors, filename, timestamp)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (user_id, document) DO UPDATE SET
             progress   = excluded.progress,
             percentage = excluded.percentage,
             device     = excluded.device,
             device_id  = COALESCE(excluded.device_id, progress.device_id),
             title      = COALESCE(excluded.title, progress.title),
             authors    = COALESCE(excluded.authors, progress.authors),
             filename   = COALESCE(excluded.filename, progress.filename),
             timestamp  = excluded.timestamp",
        params![
            user_id,
            input.document,
            input.progress,
            input.percentage,
            input.device,
            input.device_id,
            input.title,
            input.authors,
            input.filename,
            timestamp,
        ],
    )?;
    Ok(())
}

pub fn get_progress(
    conn: &Connection,
    user_id: i64,
    document: &str,
) -> rusqlite::Result<Option<ProgressRecord>> {
    conn.query_row(
        "SELECT document, progress, percentage, device, device_id, timestamp
           FROM progress WHERE user_id = ?1 AND document = ?2",
        params![user_id, document],
        |row| {
            Ok(ProgressRecord {
                document: row.get(0)?,
                progress: row.get(1)?,
                percentage: row.get(2)?,
                device: row.get(3)?,
                device_id: row.get(4)?,
                timestamp: row.get(5)?,
            })
        },
    )
    .optional()
}

pub fn list_user_summaries(conn: &Connection) -> rusqlite::Result<Vec<UserSummary>> {
    let mut statement = conn.prepare(
        "SELECT u.id, u.username, u.last_seen, COUNT(p.id), MAX(p.timestamp)
           FROM users u
           LEFT JOIN progress p ON p.user_id = u.id
          GROUP BY u.id
          ORDER BY u.username COLLATE NOCASE",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(UserSummary {
            id: row.get(0)?,
            username: row.get(1)?,
            last_seen: row.get(2)?,
            documents: row.get(3)?,
            last_sync: row.get(4)?,
        })
    })?;
    rows.collect()
}

pub fn list_recent_syncs(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<RecentSync>> {
    let mut statement = conn.prepare(
        "SELECT u.id, u.username, p.document, p.progress, p.percentage,
                p.device, p.title, p.filename, p.timestamp
           FROM progress p
           JOIN users u ON u.id = p.user_id
          ORDER BY p.timestamp DESC, p.id DESC
          LIMIT ?1",
    )?;
    let rows = statement.query_map(params![limit], |row| {
        Ok(RecentSync {
            user_id: row.get(0)?,
            username: row.get(1)?,
            document: row.get(2)?,
            progress: row.get(3)?,
            percentage: row.get(4)?,
            device: row.get(5)?,
            title: row.get(6)?,
            filename: row.get(7)?,
            timestamp: row.get(8)?,
        })
    })?;
    rows.collect()
}

pub fn list_user_documents(conn: &Connection, user_id: i64) -> rusqlite::Result<Vec<UserDocument>> {
    let mut statement = conn.prepare(
        "SELECT document, progress, percentage, device, device_id,
                title, filename, timestamp
           FROM progress
          WHERE user_id = ?1
          ORDER BY timestamp DESC",
    )?;
    let rows = statement.query_map(params![user_id], |row| {
        Ok(UserDocument {
            document: row.get(0)?,
            progress: row.get(1)?,
            percentage: row.get(2)?,
            device: row.get(3)?,
            device_id: row.get(4)?,
            title: row.get(5)?,
            filename: row.get(6)?,
            timestamp: row.get(7)?,
        })
    })?;
    rows.collect()
}

pub fn stats(conn: &Connection, since: i64) -> rusqlite::Result<Stats> {
    conn.query_row(
        "SELECT (SELECT COUNT(*) FROM users),
                (SELECT COUNT(*) FROM progress),
                (SELECT COUNT(*) FROM progress WHERE timestamp >= ?1)",
        params![since],
        |row| {
            Ok(Stats {
                users: row.get(0)?,
                documents: row.get(1)?,
                active_24h: row.get(2)?,
            })
        },
    )
}
