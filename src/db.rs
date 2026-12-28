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
-- Every file and folder of the storage as found on disk (see index.rs).
-- path: as on disk; parent: the folder it lies in, '' for the top;
-- name_lc: the name in lower case, name_key: the name as people may type
-- it in another alphabet (see translit.rs); both for the search.
CREATE TABLE IF NOT EXISTS storage_index (
    path    TEXT PRIMARY KEY,
    parent  TEXT NOT NULL,
    name_lc TEXT NOT NULL,
    name_key TEXT NOT NULL DEFAULT '',
    dir     INTEGER NOT NULL,
    size    INTEGER NOT NULL,
    mtime   INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS storage_index_parent ON storage_index(parent);

-- Size and number of files of every folder with everything below it, as
-- counted last (see index.rs). path: lower case, '' is the storage itself.
-- own_*: the files lying directly in the folder.
CREATE TABLE IF NOT EXISTS folder_totals (
    path      TEXT PRIMARY KEY,
    size      INTEGER NOT NULL,
    files     INTEGER NOT NULL,
    own_size  INTEGER NOT NULL,
    own_files INTEGER NOT NULL
);

-- Folders only, by the folder they lie in: the tree of folders asks for
-- these and must not walk through the files of a big folder.
CREATE INDEX IF NOT EXISTS storage_index_folders ON storage_index(parent) WHERE dir = 1;

-- How each person looks at a folder. who: 'admin' or 'u<user id>'.
-- names: the person's own order of the items, a JSON array of names as on
-- disk; custom: that order is switched on; tree: the subfolders are shown
-- as a tree, NULL when the person follows the general setting.
CREATE TABLE IF NOT EXISTS folder_view (
    who     TEXT NOT NULL,
    dir     TEXT NOT NULL,
    custom  INTEGER NOT NULL DEFAULT 0,
    names   TEXT NOT NULL DEFAULT '[]',
    tree    INTEGER,
    updated INTEGER NOT NULL,
    PRIMARY KEY (who, dir)
);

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
    // Folders: the name people see when it differs from the name on disk,
    // who created the folder, and for whom it is private (admin or u<id>).
    add_column(&conn, "meta", "label", "TEXT")?;
    add_column(&conn, "meta", "creator", "TEXT")?;
    add_column(&conn, "meta", "private_of", "TEXT")?;
    add_column(&conn, "storage_index", "name_key", "TEXT NOT NULL DEFAULT ''")?;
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
    conn.execute("DELETE FROM folder_view WHERE who = ?1", [format!("u{id}")])?;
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

pub fn session_by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<SessionRow>> {
    conn.query_row(
        "SELECT s.id, s.is_admin, s.user_id, u.name, u.perms
         FROM sessions s LEFT JOIN users u ON u.id = s.user_id
         WHERE s.id = ?1",
        [id],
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
    /// Folder: the name shown to people, when it differs from the disk name.
    pub label: Option<String>,
    /// Folder: who created it (`admin` or `u<id>`).
    pub creator: Option<String>,
    /// Folder: private for this person (`admin` or `u<id>`).
    pub private_of: Option<String>,
}

const META_COLUMNS: &str = "title, description, uploaded_at, uploaded_by, via, label, creator, private_of";

/// Reads a `MetaRow` from the columns of `META_COLUMNS` that start at `at`.
fn meta_row(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<MetaRow> {
    Ok(MetaRow {
        title: r.get(at)?,
        description: r.get(at + 1)?,
        uploaded_at: r.get(at + 2)?,
        uploaded_by: r.get(at + 3)?,
        via: r.get(at + 4)?,
        label: r.get(at + 5)?,
        creator: r.get(at + 6)?,
        private_of: r.get(at + 7)?,
    })
}

/// Parent path of a relative path (`a/b/c` -> `a/b`, `a` -> empty).
pub fn parent_of(path: &str) -> &str {
    path.rfind('/').map(|i| &path[..i]).unwrap_or("")
}

pub fn get_meta(conn: &Connection, path: &str) -> rusqlite::Result<Option<MetaRow>> {
    conn.query_row(&format!("SELECT {META_COLUMNS} FROM meta WHERE path = ?1"), [path], |r| meta_row(r, 0))
        .optional()
}

/// All stored metadata, keyed by full relative path. For the search, which
/// walks the whole storage.
pub fn all_meta(conn: &Connection) -> rusqlite::Result<HashMap<String, MetaRow>> {
    let mut stmt = conn.prepare(&format!("SELECT path, {META_COLUMNS} FROM meta"))?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, meta_row(r, 1)?)))?;
    rows.collect()
}

/// Metadata of the direct children of a folder, keyed by full relative path.
pub fn children_meta(conn: &Connection, parent: &str) -> rusqlite::Result<HashMap<String, MetaRow>> {
    let mut stmt = conn.prepare(&format!("SELECT path, {META_COLUMNS} FROM meta WHERE parent = ?1"))?;
    let rows = stmt.query_map([parent], |r| Ok((r.get::<_, String>(0)?, meta_row(r, 1)?)))?;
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

/// The row of a folder that has just been created.
pub fn init_folder(conn: &Connection, path: &str, creator: &str, label: Option<&str>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(path, parent, title, description, creator, label) VALUES(?1, ?2, '', '', ?3, ?4)",
        params![path, parent_of(path), creator, label],
    )?;
    Ok(())
}

/// The name people see for a folder; none shows the name on disk.
pub fn set_label(conn: &Connection, path: &str, label: Option<&str>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(path, parent, title, description, label) VALUES(?1, ?2, '', '', ?3)
         ON CONFLICT(path) DO UPDATE SET label = excluded.label",
        params![path, parent_of(path), label],
    )?;
    Ok(())
}

/// Marks a folder private for its owner (`admin` or `u<id>`), or open again.
pub fn set_private(conn: &Connection, path: &str, owner: Option<&str>) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(path, parent, title, description, private_of) VALUES(?1, ?2, '', '', ?3)
         ON CONFLICT(path) DO UPDATE SET private_of = excluded.private_of",
        params![path, parent_of(path), owner],
    )?;
    Ok(())
}

/// Every private folder with its owner.
pub fn private_folders(conn: &Connection) -> rusqlite::Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare("SELECT path, private_of FROM meta WHERE private_of IS NOT NULL")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

pub fn user_name(conn: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
    conn.query_row("SELECT name FROM users WHERE id = ?1", [id], |r| r.get(0)).optional()
}

/// Records a fresh upload. Any older row at this path belonged to a file
/// that is gone, so it is replaced as a whole.
pub fn set_meta_upload(
    conn: &Connection,
    path: &str,
    actor: &str,
    via: Option<&str>,
    label: Option<&str>,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR REPLACE INTO meta(path, parent, title, description, uploaded_at, uploaded_by, via, label)
         VALUES(?1, ?2, '', '', ?3, ?4, ?5, ?6)",
        params![path, parent_of(path), now(), actor, via, label],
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
    conn.execute(
        "DELETE FROM folder_view WHERE dir = ?1 OR (dir > ?1 || '/' AND dir < ?1 || '0')",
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
    // The way people look at a folder follows it too...
    conn.execute(
        "UPDATE folder_view SET dir = ?2 || substr(dir, length(?1) + 1)
         WHERE dir = ?1 OR (dir > ?1 || '/' AND dir < ?1 || '0')",
        params![old, new],
    )?;
    // ...and a renamed item keeps its place in everybody's own order.
    if parent_of(old) == parent_of(new) {
        view_rename_item(conn, parent_of(old), name_of(old), name_of(new))?;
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

// ------------------------------------------------------ the look of a folder

/// How one person looks at one folder (see the table `folder_view`).
#[derive(Default, Clone, Debug, PartialEq)]
pub struct ViewRow {
    /// The person's own order is switched on.
    pub custom: bool,
    /// That order: names as on disk. Kept when the order is switched off.
    pub names: Vec<String>,
    /// Subfolders as a tree; `None`: as the general setting says.
    pub tree: Option<bool>,
}

pub fn get_view(conn: &Connection, who: &str, dir: &str) -> rusqlite::Result<ViewRow> {
    let found = conn
        .query_row(
            "SELECT custom, names, tree FROM folder_view WHERE who = ?1 AND dir = ?2",
            params![who, dir],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<i64>>(2)?)),
        )
        .optional()?;
    Ok(match found {
        Some((custom, names, tree)) => ViewRow {
            custom: custom != 0,
            names: serde_json::from_str(&names).unwrap_or_default(),
            tree: tree.map(|t| t != 0),
        },
        None => ViewRow::default(),
    })
}

pub fn set_view(conn: &Connection, who: &str, dir: &str, view: &ViewRow) -> rusqlite::Result<()> {
    let names = serde_json::to_string(&view.names).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO folder_view (who, dir, custom, names, tree, updated) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(who, dir) DO UPDATE SET custom = ?3, names = ?4, tree = ?5, updated = ?6",
        params![who, dir, view.custom as i64, names, view.tree.map(|t| t as i64), now()],
    )?;
    Ok(())
}

/// An item of a folder got another name: it keeps its place in the own
/// order of every person.
fn view_rename_item(conn: &Connection, dir: &str, old: &str, new: &str) -> rusqlite::Result<()> {
    let rows: Vec<(String, String)> = {
        let mut stmt = conn.prepare("SELECT who, names FROM folder_view WHERE dir = ?1 AND names <> '[]'")?;
        let rows = stmt.query_map([dir], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (who, names) in rows {
        let mut names: Vec<String> = serde_json::from_str(&names).unwrap_or_default();
        if !names.iter().any(|n| n == old) {
            continue;
        }
        names.retain(|n| n != new);
        for name in names.iter_mut().filter(|n| *n == old) {
            *name = new.to_string();
        }
        let names = serde_json::to_string(&names).unwrap_or_else(|_| "[]".into());
        conn.execute("UPDATE folder_view SET names = ?3 WHERE who = ?1 AND dir = ?2", params![who, dir, names])?;
    }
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

/// The journal keeps three years: older entries are removed.
pub const LOG_KEEP_DAYS: i64 = 3 * 365;

/// Removes journal entries older than `LOG_KEEP_DAYS`; returns how many.
pub fn prune_log(conn: &Connection) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM log WHERE ts < ?1", [now() - LOG_KEEP_DAYS * 86_400])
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_keeps_three_years() {
        let conn = open(Path::new(":memory:")).unwrap();
        add_log(&conn, "Anna", "upload", "a.txt", "1");
        add_log_via(&conn, "@admin", "Claude Code", "upload", "b.zip", "2");
        let old = now() - (LOG_KEEP_DAYS + 1) * 86_400;
        conn.execute("UPDATE log SET ts = ?1 WHERE path = 'a.txt'", [old]).unwrap();
        assert_eq!(prune_log(&conn).unwrap(), 1);
        let left = list_log(&conn, 0, 10).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].via, "Claude Code");
        assert_eq!(prune_log(&conn).unwrap(), 0);
    }

    #[test]
    fn new_columns_are_added_once() {
        let conn = open(Path::new(":memory:")).unwrap();
        // Opening an existing database runs the same step again.
        add_column(&conn, "meta", "via", "TEXT").unwrap();
        add_column(&conn, "log", "via", "TEXT NOT NULL DEFAULT ''").unwrap();
        set_meta_upload(&conn, "Backups/x.zip", "@admin", Some("Claude Code"), None).unwrap();
        assert_eq!(get_meta(&conn, "Backups/x.zip").unwrap().unwrap().via.as_deref(), Some("Claude Code"));
    }
}

// ---------------------------------------------------------- storage index

/// One file or folder of the storage as the index knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexRow {
    /// Path inside the storage, as on disk.
    pub path: String,
    pub dir: bool,
    /// Bytes of a file; 0 for a folder (its totals are in `folder_totals`).
    pub size: u64,
    pub mtime: i64,
}

/// One row of `folder_totals`: path, size, files, own size, own files.
pub type TotalRow = (String, u64, u64, u64, u64);

fn index_row(r: &rusqlite::Row) -> rusqlite::Result<IndexRow> {
    Ok(IndexRow { path: r.get(0)?, dir: r.get::<_, i64>(1)? != 0, size: r.get::<_, i64>(2)?.max(0) as u64, mtime: r.get(3)? })
}

/// The bounds of everything below a folder: paths from `<folder>/` up to,
/// not including, `<folder>0` (the character after the slash).
fn below(folder: &str) -> (String, String) {
    (format!("{folder}/"), format!("{folder}0"))
}

pub fn index_clear(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch("DELETE FROM storage_index; DELETE FROM folder_totals;")
}

pub fn index_put(conn: &mut Connection, rows: &[IndexRow]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO storage_index(path, parent, name_lc, name_key, dir, size, mtime) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for row in rows {
            let name = row.path.rsplit('/').next().unwrap_or(&row.path);
            let key = crate::translit::plain(name);
            stmt.execute(params![row.path, parent_of(&row.path), name.to_lowercase(), key, row.dir as i64, row.size as i64, row.mtime])?;
        }
    }
    tx.commit()
}

pub fn index_get(conn: &Connection, path: &str) -> rusqlite::Result<Option<IndexRow>> {
    conn.query_row("SELECT path, dir, size, mtime FROM storage_index WHERE path = ?1", [path], index_row).optional()
}

/// What lies directly in a folder.
pub fn index_children(conn: &Connection, folder: &str) -> rusqlite::Result<Vec<IndexRow>> {
    let mut stmt = conn.prepare_cached("SELECT path, dir, size, mtime FROM storage_index WHERE parent = ?1")?;
    let rows = stmt.query_map([folder], index_row)?;
    rows.collect()
}

/// A folder as the tree of folders shows it.
pub struct FolderRow {
    /// Path as on disk.
    pub path: String,
    pub mtime: i64,
    /// The name people see, when it differs from the name on disk.
    pub label: Option<String>,
    /// Private for this person (`admin` or `u<id>`).
    pub private_of: Option<String>,
    /// There are folders inside.
    pub kids: bool,
}

const FOLDER_COLUMNS: &str = "s.path, s.mtime, m.label, m.private_of,
    EXISTS(SELECT 1 FROM storage_index c WHERE c.parent = s.path AND c.dir = 1)";

fn folder_row(r: &rusqlite::Row) -> rusqlite::Result<FolderRow> {
    Ok(FolderRow { path: r.get(0)?, mtime: r.get(1)?, label: r.get(2)?, private_of: r.get(3)?, kids: r.get::<_, i64>(4)? != 0 })
}

/// The folders lying directly in a folder.
pub fn index_subfolders(conn: &Connection, folder: &str) -> rusqlite::Result<Vec<FolderRow>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {FOLDER_COLUMNS} FROM storage_index s LEFT JOIN meta m ON m.path = s.path
         WHERE s.parent = ?1 AND s.dir = 1"
    ))?;
    let rows = stmt.query_map([folder], folder_row)?;
    rows.collect()
}

/// The folders deeper than directly in a folder, the shallow ones first,
/// `take` at most.
pub fn index_folders_below(conn: &Connection, folder: &str, take: usize) -> rusqlite::Result<Vec<FolderRow>> {
    let depth = "length(s.path) - length(replace(s.path, '/', ''))";
    if folder.is_empty() {
        let mut stmt = conn.prepare_cached(&format!(
            "SELECT {FOLDER_COLUMNS} FROM storage_index s LEFT JOIN meta m ON m.path = s.path
             WHERE s.dir = 1 AND s.parent <> '' ORDER BY {depth}, s.path LIMIT ?1"
        ))?;
        let rows = stmt.query_map([take as i64], folder_row)?;
        return rows.collect();
    }
    let (from, to) = below(folder);
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {FOLDER_COLUMNS} FROM storage_index s LEFT JOIN meta m ON m.path = s.path
         WHERE s.dir = 1 AND s.path >= ?1 AND s.path < ?2 AND s.parent <> ?3 ORDER BY {depth}, s.path LIMIT ?4"
    ))?;
    let rows = stmt.query_map(params![from, to, folder, take as i64], folder_row)?;
    rows.collect()
}

/// Every known folder with its time of change.
pub fn index_folders(conn: &Connection) -> rusqlite::Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare("SELECT path, mtime FROM storage_index WHERE dir = 1")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    rows.collect()
}

/// Forgets an item and, for a folder, everything below it.
pub fn index_drop(conn: &Connection, path: &str) -> rusqlite::Result<()> {
    let (from, to) = below(path);
    conn.execute("DELETE FROM storage_index WHERE path = ?1 OR (path >= ?2 AND path < ?3)", params![path, from, to])?;
    Ok(())
}

/// Gives every item below `start` (empty: everywhere) whose name on disk
/// has `word` (lower case) in it, or whose key has `key` or `tail` in it
/// (see translit.rs; an empty one is not looked for).
pub fn index_find(
    conn: &Connection,
    word: &str,
    key: &str,
    tail: &str,
    start: &str,
    take: &mut dyn FnMut(IndexRow),
) -> rusqlite::Result<()> {
    let (from, to) = if start.is_empty() { (String::new(), "\u{10FFFF}".to_string()) } else { below(start) };
    let mut stmt = conn.prepare_cached(
        "SELECT path, dir, size, mtime FROM storage_index
         WHERE (instr(name_lc, ?1) > 0 OR (?4 <> '' AND instr(name_key, ?4) > 0) OR (?5 <> '' AND instr(name_key, ?5) > 0))
           AND path >= ?2 AND path < ?3",
    )?;
    let mut rows = stmt.query(params![word, from, to, key, tail])?;
    while let Some(row) = rows.next()? {
        take(index_row(row)?);
    }
    Ok(())
}

/// Writes the search keys of the next `take` items after `after` anew.
/// Gives the last path done; `None` when nothing was left.
pub fn index_rekey(conn: &mut Connection, after: &str, take: usize) -> rusqlite::Result<Option<String>> {
    let paths: Vec<String> = {
        let mut stmt = conn.prepare_cached("SELECT path FROM storage_index WHERE path > ?1 ORDER BY path LIMIT ?2")?;
        let rows = stmt.query_map(params![after, take as i64], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached("UPDATE storage_index SET name_key = ?1 WHERE path = ?2")?;
        for path in &paths {
            let name = path.rsplit('/').next().unwrap_or(path);
            stmt.execute(params![crate::translit::plain(name), path])?;
        }
    }
    tx.commit()?;
    Ok(paths.into_iter().next_back())
}

pub fn totals_load(conn: &Connection) -> rusqlite::Result<Vec<TotalRow>> {
    let mut stmt = conn.prepare("SELECT path, size, files, own_size, own_files FROM folder_totals")?;
    let rows = stmt.query_map([], |r| {
        let n = |at: usize| r.get::<_, i64>(at).map(|v| v.max(0) as u64);
        Ok((r.get(0)?, n(1)?, n(2)?, n(3)?, n(4)?))
    })?;
    rows.collect()
}

pub fn totals_put(conn: &mut Connection, rows: &[TotalRow]) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO folder_totals(path, size, files, own_size, own_files) VALUES(?1, ?2, ?3, ?4, ?5)",
        )?;
        for (path, size, files, own_size, own_files) in rows {
            stmt.execute(params![path, *size as i64, *files as i64, *own_size as i64, *own_files as i64])?;
        }
    }
    tx.commit()
}

/// Forgets the totals of folders that are gone (lower case), with the
/// folders below them.
pub fn totals_drop(conn: &Connection, gone: &[String]) -> rusqlite::Result<()> {
    for folder in gone {
        let (from, to) = below(folder);
        conn.execute("DELETE FROM folder_totals WHERE path = ?1 OR (path >= ?2 AND path < ?3)", params![folder, from, to])?;
    }
    Ok(())
}
