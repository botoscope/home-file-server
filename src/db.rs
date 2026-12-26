//! SQLite storage for everything the file system cannot hold: settings,
//! users, sessions, file metadata and the action journal.
//!
//! Metadata is keyed by the path relative to the storage folder, with `/`
//! as the separator. The root has the empty path.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, Connection, OptionalExtension};

use crate::state::now;

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS users (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    name       TEXT NOT NULL,
    pin_hash   TEXT NOT NULL,
    perms      INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS sessions (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    token_hash TEXT NOT NULL UNIQUE,
    user_id    INTEGER REFERENCES users(id) ON DELETE CASCADE,
    is_admin   INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS meta (
    path        TEXT PRIMARY KEY,
    parent      TEXT NOT NULL,
    title       TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    uploaded_at INTEGER,
    uploaded_by TEXT
);
CREATE INDEX IF NOT EXISTS meta_parent ON meta(parent);

CREATE TABLE IF NOT EXISTS log (
    id     INTEGER PRIMARY KEY AUTOINCREMENT,
    ts     INTEGER NOT NULL,
    actor  TEXT NOT NULL,
    action TEXT NOT NULL,
    path   TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT ''
);

-- Where each person stopped listening in a folder with audio files.
-- who: 'admin' or 'u<user id>'.
CREATE TABLE IF NOT EXISTS listen (
    who      TEXT NOT NULL,
    dir      TEXT NOT NULL,
    file     TEXT NOT NULL,
    position REAL NOT NULL,
    updated  INTEGER NOT NULL,
    PRIMARY KEY (who, dir)
);

-- Secret keys the administrator makes for programs (Claude Code and the
-- like). A program with a key works on the administrator's behalf: it reads,
-- and with can_write it also creates. Only the SHA-256 of a key is stored.
CREATE TABLE IF NOT EXISTS agent_keys (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    name      TEXT NOT NULL,
    can_write INTEGER NOT NULL DEFAULT 0,
    key_hash  TEXT NOT NULL UNIQUE,
    created   INTEGER NOT NULL,
    last_used INTEGER NOT NULL DEFAULT 0
);
";

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.execute_batch(SCHEMA)?;
    // Columns added after the first release. `via` names the program that
    // did the action on a person's behalf ("Claude Code"); empty for a person.
    add_column(&conn, "meta", "via", "TEXT")?;
    add_column(&conn, "log", "via", "TEXT NOT NULL DEFAULT ''")?;
    Ok(conn)
}

fn add_column(conn: &Connection, table: &str, column: &str, declaration: &str) -> rusqlite::Result<()> {
    let exists = conn
        .prepare(&format!("SELECT 1 FROM pragma_table_info('{table}') WHERE name = ?1"))?
        .exists([column])?;
    if !exists {
        conn.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {declaration}"), [])?;
    }
    Ok(())
}

// ---------------------------------------------------------------- settings

pub fn get_setting(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
        .optional()
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

// ------------------------------------------------------------------- users

pub struct UserRow {
    pub id: i64,
    pub name: String,
    pub perms: u32,
    pub created_at: i64,
}

pub fn list_users(conn: &Connection) -> rusqlite::Result<Vec<UserRow>> {
    let mut stmt =
        conn.prepare("SELECT id, name, perms, created_at FROM users ORDER BY name COLLATE NOCASE")?;
    let rows = stmt.query_map([], |r| {
        Ok(UserRow { id: r.get(0)?, name: r.get(1)?, perms: r.get(2)?, created_at: r.get(3)? })
    })?;
    rows.collect()
}

/// Pairs of user id and PIN hash, for telling who a typed PIN belongs to.
pub fn user_hashes(conn: &Connection) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare("SELECT id, pin_hash FROM users")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

pub fn insert_user(conn: &Connection, name: &str, pin_hash: &str, perms: u32) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO users(name, pin_hash, perms, created_at) VALUES(?1, ?2, ?3, ?4)",
        params![name, pin_hash, perms, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn user_exists(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT 1 FROM users WHERE id = ?1", [id], |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
}

pub fn update_user(
    conn: &Connection,
    id: i64,
    name: Option<&str>,
    pin_hash: Option<&str>,
    perms: Option<u32>,
) -> rusqlite::Result<()> {
    if let Some(name) = name {
        conn.execute("UPDATE users SET name = ?1 WHERE id = ?2", params![name, id])?;
    }
    if let Some(hash) = pin_hash {
        conn.execute("UPDATE users SET pin_hash = ?1 WHERE id = ?2", params![hash, id])?;
        // A new PIN signs the user out on every device.
        conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
    }
    if let Some(perms) = perms {
        conn.execute("UPDATE users SET perms = ?1 WHERE id = ?2", params![perms, id])?;
    }
    Ok(())
}

pub fn delete_user(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", [id])?;
    conn.execute("DELETE FROM listen WHERE who = ?1", [format!("u{id}")])?;
    conn.execute("DELETE FROM users WHERE id = ?1", [id])?;
    Ok(())
}

// ---------------------------------------------------------------- sessions

pub struct SessionRow {
    pub id: i64,
    pub is_admin: bool,
    pub user_id: Option<i64>,
    pub name: Option<String>,
    pub perms: Option<u32>,
}

pub fn create_session(
    conn: &Connection,
    token_hash: &str,
    user_id: Option<i64>,
    is_admin: bool,
) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO sessions(token_hash, user_id, is_admin, created_at) VALUES(?1, ?2, ?3, ?4)",
        params![token_hash, user_id, is_admin, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn find_session(conn: &Connection, token_hash: &str) -> rusqlite::Result<Option<SessionRow>> {
    conn.query_row(
        "SELECT s.id, s.is_admin, s.user_id, u.name, u.perms
         FROM sessions s LEFT JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ?1",
        [token_hash],
        |r| {
            Ok(SessionRow {
                id: r.get(0)?,
                is_admin: r.get(1)?,
                user_id: r.get(2)?,
                name: r.get(3)?,
                perms: r.get(4)?,
            })
        },
    )
    .optional()
}

pub fn session_exists(conn: &Connection, id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT 1 FROM sessions WHERE id = ?1", [id], |_| Ok(()))
        .optional()
        .map(|r| r.is_some())
}

pub fn delete_session(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM sessions WHERE id = ?1", [id])?;
    Ok(())
}

// -------------------------------------------------------------------- meta

#[derive(Default, Clone)]
pub struct MetaRow {
    pub title: String,
    pub description: String,
    pub uploaded_at: Option<i64>,
    pub uploaded_by: Option<String>,
    /// Program that uploaded the file for that person, if any.
    pub via: Option<String>,
}

/// Parent path of a relative path (`a/b/c` -> `a/b`, `a` -> empty).
pub fn parent_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

pub fn get_meta(conn: &Connection, path: &str) -> rusqlite::Result<Option<MetaRow>> {
    conn.query_row(
        "SELECT title, description, uploaded_at, uploaded_by, via FROM meta WHERE path = ?1",
        [path],
        |r| {
            Ok(MetaRow {
                title: r.get(0)?,
                description: r.get(1)?,
                uploaded_at: r.get(2)?,
                uploaded_by: r.get(3)?,
                via: r.get(4)?,
            })
        },
    )
    .optional()
}

/// Metadata of the direct children of a folder, keyed by full relative path.
pub fn children_meta(conn: &Connection, parent: &str) -> rusqlite::Result<HashMap<String, MetaRow>> {
    let mut stmt = conn.prepare(
        "SELECT path, title, description, uploaded_at, uploaded_by, via FROM meta WHERE parent = ?1",
    )?;
    let rows = stmt.query_map([parent], |r| {
        Ok((
            r.get::<_, String>(0)?,
            MetaRow {
                title: r.get(1)?,
                description: r.get(2)?,
                uploaded_at: r.get(3)?,
                uploaded_by: r.get(4)?,
                via: r.get(5)?,
            },
        ))
    })?;
    rows.collect()
}

pub fn set_meta_text(conn: &Connection, path: &str, title: &str, description: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(path, parent, title, description) VALUES(?1, ?2, ?3, ?4)
         ON CONFLICT(path) DO UPDATE SET title = excluded.title, description = excluded.description",
        params![path, parent_of(path), title, description],
    )?;
    Ok(())
}

/// Records a fresh upload. Any older row at this path belonged to a file
/// that is gone, so it is replaced as a whole.
pub fn set_meta_upload(conn: &Connection, path: &str, actor: &str, via: Option<&str>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(path, parent, title, description, uploaded_at, uploaded_by, via)
         VALUES(?1, ?2, '', '', ?3, ?4, ?5)",
        params![path, parent_of(path), now(), actor, via],
    )?;
    Ok(())
}

/// Deletes the metadata of an item and of everything below it.
pub fn delete_meta(conn: &Connection, path: &str) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM meta WHERE path = ?1 OR (path > ?1 || '/' AND path < ?1 || '0')",
        [path],
    )?;
    conn.execute(
        "DELETE FROM listen WHERE dir = ?1 OR (dir > ?1 || '/' AND dir < ?1 || '0')",
        [path],
    )?;
    Ok(())
}

/// Moves the metadata of an item (and of everything below it) to a new path.
pub fn rename_meta(conn: &Connection, old: &str, new: &str) -> rusqlite::Result<()> {
    if old == new {
        return Ok(());
    }
    delete_meta(conn, new)?;
    conn.execute(
        "UPDATE meta SET
            path = ?2 || substr(path, length(?1) + 1),
            parent = CASE WHEN path = ?1 THEN ?3 ELSE ?2 || substr(parent, length(?1) + 1) END
         WHERE path = ?1 OR (path > ?1 || '/' AND path < ?1 || '0')",
        params![old, new, parent_of(new)],
    )?;
    // Listening positions follow a renamed or moved folder...
    conn.execute(
        "UPDATE listen SET dir = ?2 || substr(dir, length(?1) + 1)
         WHERE dir = ?1 OR (dir > ?1 || '/' AND dir < ?1 || '0')",
        params![old, new],
    )?;
    // ...and a file renamed inside its folder.
    if parent_of(old) == parent_of(new) {
        conn.execute(
            "UPDATE listen SET file = ?3 WHERE dir = ?1 AND file = ?2",
            params![parent_of(old), name_of(old), name_of(new)],
        )?;
    }
    Ok(())
}

/// The last component of a relative path.
fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

// ---------------------------------------------------------------- listening

/// The file and the second where this person stopped in this folder.
pub fn get_listen(conn: &Connection, who: &str, dir: &str) -> rusqlite::Result<Option<(String, f64)>> {
    conn.query_row(
        "SELECT file, position FROM listen WHERE who = ?1 AND dir = ?2",
        params![who, dir],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

pub fn set_listen(conn: &Connection, who: &str, dir: &str, file: &str, position: f64) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO listen (who, dir, file, position, updated) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(who, dir) DO UPDATE SET file = ?3, position = ?4, updated = ?5",
        params![who, dir, file, position, crate::state::now()],
    )?;
    Ok(())
}

/// Drops metadata rows of a folder's children that are no longer on disk
/// (removed or renamed outside of the interface).
pub fn prune_children(conn: &Connection, gone: &[String]) -> rusqlite::Result<()> {
    for path in gone {
        delete_meta(conn, path)?;
    }
    Ok(())
}

// ----------------------------------------------------------------- journal

pub struct LogRow {
    pub id: i64,
    pub ts: i64,
    pub actor: String,
    pub action: String,
    pub path: String,
    pub detail: String,
    pub via: String,
}

pub fn add_log(conn: &Connection, actor: &str, action: &str, path: &str, detail: &str) {
    add_log_via(conn, actor, "", action, path, detail);
}

/// Journal entry of an action a program did for a person.
pub fn add_log_via(conn: &Connection, actor: &str, via: &str, action: &str, path: &str, detail: &str) {
    let result = conn.execute(
        "INSERT INTO log(ts, actor, action, path, detail, via) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![now(), actor, action, path, detail, via],
    );
    if let Err(e) = result {
        crate::log_error!("journal: {e}");
    }
}

/// Journal entries, newest first. `before` = 0 starts from the newest.
pub fn list_log(conn: &Connection, before: i64, limit: i64) -> rusqlite::Result<Vec<LogRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, ts, actor, action, path, detail, via FROM log
         WHERE (?1 = 0 OR id < ?1) ORDER BY id DESC LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![before, limit], |r| {
        Ok(LogRow {
            id: r.get(0)?,
            ts: r.get(1)?,
            actor: r.get(2)?,
            action: r.get(3)?,
            path: r.get(4)?,
            detail: r.get(5)?,
            via: r.get(6)?,
        })
    })?;
    rows.collect()
}

// -------------------------------------------------------------- agent keys

pub struct AgentKey {
    pub id: i64,
    pub name: String,
    pub can_write: bool,
    pub created: i64,
    pub last_used: i64,
}

const AGENT_KEY_COLUMNS: &str = "id, name, can_write, created, last_used FROM agent_keys";

fn agent_key_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<AgentKey> {
    Ok(AgentKey {
        id: r.get(0)?,
        name: r.get(1)?,
        can_write: r.get::<_, i64>(2)? != 0,
        created: r.get(3)?,
        last_used: r.get(4)?,
    })
}

pub fn insert_agent_key(conn: &Connection, name: &str, can_write: bool, key_hash: &str) -> rusqlite::Result<i64> {
    conn.execute(
        "INSERT INTO agent_keys(name, can_write, key_hash, created) VALUES(?1, ?2, ?3, ?4)",
        params![name, can_write as i64, key_hash, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn find_agent_key(conn: &Connection, key_hash: &str) -> rusqlite::Result<Option<AgentKey>> {
    conn.query_row(&format!("SELECT {AGENT_KEY_COLUMNS} WHERE key_hash = ?1"), [key_hash], agent_key_row)
        .optional()
}

pub fn get_agent_key(conn: &Connection, id: i64) -> rusqlite::Result<Option<AgentKey>> {
    conn.query_row(&format!("SELECT {AGENT_KEY_COLUMNS} WHERE id = ?1"), [id], agent_key_row)
        .optional()
}

pub fn list_agent_keys(conn: &Connection) -> rusqlite::Result<Vec<AgentKey>> {
    let mut stmt = conn.prepare(&format!("SELECT {AGENT_KEY_COLUMNS} ORDER BY id"))?;
    let rows = stmt.query_map([], agent_key_row)?;
    rows.collect()
}

pub fn delete_agent_key(conn: &Connection, id: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM agent_keys WHERE id = ?1", [id])?;
    Ok(())
}

pub fn touch_agent_key(conn: &Connection, id: i64) {
    let _ = conn.execute("UPDATE agent_keys SET last_used = ?2 WHERE id = ?1", params![id, now()]);
}
