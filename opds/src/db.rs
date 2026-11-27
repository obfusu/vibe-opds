use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use rusqlite::{Connection, OptionalExtension, params};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    username      TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL,
    last_seen     INTEGER
);
PRAGMA user_version = 1;
"#;

#[derive(Debug, Clone)]
pub struct User {
    pub id: i64,
    pub username: String,
    pub created_at: i64,
    pub last_seen: Option<i64>,
}

pub fn init(conn: &Connection) -> rusqlite::Result<()> {
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.busy_timeout(std::time::Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)
}

pub fn hash_password(password: &str) -> Result<String, String> {
    Argon2::default()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| format!("could not hash password: {error}"))
}

pub fn verify_password(hash: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

pub fn create_user(
    conn: &Connection,
    username: &str,
    password_hash: &str,
    created_at: i64,
) -> rusqlite::Result<bool> {
    let changed = conn.execute(
        "INSERT OR IGNORE INTO users (username, password_hash, created_at)
         VALUES (?1, ?2, ?3)",
        params![username, password_hash, created_at],
    )?;
    Ok(changed == 1)
}

pub fn find_user(conn: &Connection, username: &str) -> rusqlite::Result<Option<(User, String)>> {
    conn.query_row(
        "SELECT id, username, created_at, last_seen, password_hash
           FROM users WHERE username = ?1",
        params![username],
        |row| {
            Ok((
                User {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    created_at: row.get(2)?,
                    last_seen: row.get(3)?,
                },
                row.get(4)?,
            ))
        },
    )
    .optional()
}

pub fn list_users(conn: &Connection) -> rusqlite::Result<Vec<User>> {
    let mut statement = conn.prepare(
        "SELECT id, username, created_at, last_seen
           FROM users ORDER BY username COLLATE NOCASE",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(User {
            id: row.get(0)?,
            username: row.get(1)?,
            created_at: row.get(2)?,
            last_seen: row.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn update_password(
    conn: &Connection,
    id: i64,
    password_hash: &str,
) -> rusqlite::Result<Option<String>> {
    let username = conn
        .query_row(
            "SELECT username FROM users WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()?;
    if username.is_some() {
        conn.execute(
            "UPDATE users SET password_hash = ?2 WHERE id = ?1",
            params![id, password_hash],
        )?;
    }
    Ok(username)
}

pub fn delete_user(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    let username = conn
        .query_row(
            "SELECT username FROM users WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )
        .optional()?;
    if username.is_some() {
        conn.execute("DELETE FROM users WHERE id = ?1", params![id])?;
    }
    Ok(username)
}

/// Update `last_seen` at most once a minute to avoid a write on every request.
pub fn touch_user(conn: &Connection, id: i64, now: i64) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE users SET last_seen = ?2
          WHERE id = ?1 AND (last_seen IS NULL OR last_seen < ?2 - 60)",
        params![id, now],
    )?;
    Ok(())
}
