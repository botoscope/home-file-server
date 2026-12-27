//! Programs that work for the administrator, such as Claude Code.
//!
//! The administrator makes a secret key on the settings page (read only, or
//! read and create) and gives it to the program in a file. The program then
//! talks to plain HTTP addresses under `/api/agent/` with the key in the
//! `Authorization: Bearer` header. Destroying the key on the settings page
//! cuts the program off at once.
//!
//! What a program does is recorded as done by the administrator "through"
//! the name of its key (for example "Claude Code"): in the file properties,
//! in the list and in the journal.
//!
//! A program can read and, if allowed, create (folders, uploads,
//! descriptions). It can never delete, rename or move anything, and it has
//! no access to users, settings or the journal.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{self, Principal, ADMIN_ACTOR};
use crate::db;
use crate::error::ApiError;
use crate::files::{self, abs, clean_rel, join_rel, valid_name, UploadTarget, UploadTrace};
use crate::state::{random_bytes, to_hex, Shared};

/// Prefix of a key, to tell it from anything else at a glance.
const KEY_PREFIX: &str = "fsk_";
const KEY_NAME_MAX: usize = 40;
const DEFAULT_KEY_NAME: &str = "Claude Code";
/// Entries of one folder shown to a program at once.
const LIST_MAX: usize = 1000;
const TITLE_MAX: usize = 200;
const DESCRIPTION_MAX: usize = 2000;

#[derive(Default)]
pub struct AgentState {
    /// When `last_used` of a key was written last, to do it once a minute.
    touched: Mutex<HashMap<i64, Instant>>,
}

/// Text from a client made safe to store and show: no control characters,
/// trimmed, limited in length.
fn tidy(text: &str, max: usize) -> String {
    text.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(max).collect()
}

// ------------------------------------------ keys (administrator, the page)

#[derive(Deserialize)]
pub struct NewKey {
    #[serde(default)]
    name: String,
    #[serde(default)]
    write: bool,
}

/// `GET /api/admin/agent-keys`
pub async fn keys_list(State(state): State<Shared>, user: Principal) -> Result<Json<Value>, ApiError> {
    user.require_admin()?;
    let items: Vec<Value> = db::list_agent_keys(&state.db())?
        .iter()
        .map(|k| json!({ "id": k.id, "name": k.name, "write": k.can_write, "created": k.created, "last_used": k.last_used }))
        .collect();
    Ok(Json(json!({ "items": items })))
}

/// `POST /api/admin/agent-keys`: makes a key. The key itself is in this
/// answer only; the database keeps its hash.
pub async fn key_create(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<NewKey>,
) -> Result<Json<Value>, ApiError> {
    user.require_admin()?;
    let mut name = tidy(&body.name, KEY_NAME_MAX);
    if name.is_empty() {
        name = DEFAULT_KEY_NAME.to_string();
    }
    let key = format!("{KEY_PREFIX}{}", to_hex(&random_bytes(32)));
    let conn = state.db();
    let id = db::insert_agent_key(&conn, &name, body.write, &auth::token_hash(&key))?;
    db::add_log(&conn, user.actor(), "agent_add", "", &name);
    crate::log_info!("key made for \"{name}\" ({})", if body.write { "read and create" } else { "read only" });
    Ok(Json(json!({ "id": id, "name": name, "write": body.write, "key": key })))
}

/// `DELETE /api/admin/agent-keys/{id}`: the key stops working at once.
pub async fn key_delete(
    State(state): State<Shared>,
    user: Principal,
    UrlPath(id): UrlPath<i64>,
) -> Result<Json<Value>, ApiError> {
    user.require_admin()?;
    let conn = state.db();
    let key = db::get_agent_key(&conn, id)?.ok_or_else(ApiError::not_found)?;
    db::delete_agent_key(&conn, id)?;
    db::add_log(&conn, user.actor(), "agent_remove", "", &key.name);
    crate::log_info!("key of \"{}\" destroyed", key.name);
    Ok(Json(json!({ "ok": true })))
}

// ------------------------------------------------- answers for the program

/// An error answer for a program: the short code plus a sentence it can act on.
pub struct AgentError(ApiError);

impl<E: Into<ApiError>> From<E> for AgentError {
    fn from(e: E) -> Self {
        AgentError(e.into())
    }
}

impl IntoResponse for AgentError {
    fn into_response(self) -> Response {
        let body = json!({ "error": self.0.code, "message": explain(self.0.code) });
        (self.0.status, Json(body)).into_response()
    }
}

type AgentResult = Result<Json<Value>, AgentError>;

/// The server's short error codes in words a program can act on.
pub(crate) fn explain(code: &str) -> &'static str {
    match code {
        "auth" => "The key is missing, wrong or was destroyed by the administrator. Do not retry; ask the user for a new key file.",
        "forbidden" => "This key is read only: the administrator did not allow creating anything. Do not retry; tell the user.",
        "not_found" => "Not found: there is no such file or folder on the home server.",
        "bad_name" => "The name is not allowed. A name cannot contain \\ / : * ? \" < > | or end with a dot or a space.",
        "bad_path" => "The path is not allowed. Use a path relative to the storage root with forward slashes and no '..'.",
        "bad_query" => "The search query must be 2 to 100 characters: a word or a part of the name you look for.",
        "is_folder" => "This is a folder. Only single files can be downloaded: list the folder and fetch its files one by one.",
        "is_file" => "A file with this name is in the way, a folder cannot be created there.",
        "exists" => "Something with this name already exists there.",
        "io_denied" => "The server could not write there: the file is in use or protected.",
        "upload_aborted" => "The upload broke before the whole file arrived. Send the file again.",
        "root_unavailable" | "setup_required" => "The storage folder of the home server is not available right now.",
        "too_long" => "The text is too long (title up to 200 characters, description up to 2000).",
        _ => "The home server could not do this (internal error).",
    }
}

// --------------------------------------------------------- who is calling

struct Agent {
    /// Name of the key: written next to the administrator as "through ...".
    name: String,
    can_write: bool,
}

impl Agent {
    fn require_write(&self) -> Result<(), AgentError> {
        if self.can_write {
            Ok(())
        } else {
            Err(ApiError::forbidden().into())
        }
    }
}

fn agent(state: &Shared, headers: &HeaderMap) -> Result<Agent, AgentError> {
    let key = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|key| key.starts_with(KEY_PREFIX) && key.len() <= 200)
        .ok_or_else(ApiError::auth)?;
    // Letters from the mailbox come in through this same door, with a key
    // that lives in memory only and the rights set for the mailbox.
    if state.mailbox.is_own_key(key) {
        let cfg = crate::mailbox::Config::load(&state.db());
        return Ok(Agent { name: cfg.name, can_write: cfg.write });
    }
    let row = db::find_agent_key(&state.db(), &auth::token_hash(key))?.ok_or_else(ApiError::auth)?;
    {
        let mut touched = state.agent.touched.lock().unwrap_or_else(|e| e.into_inner());
        if touched.get(&row.id).map_or(true, |at| at.elapsed() > Duration::from_secs(60)) {
            touched.insert(row.id, Instant::now());
            db::touch_agent_key(&state.db(), row.id);
        }
    }
    Ok(Agent { name: row.name, can_write: row.can_write })
}

// ------------------------------------------------------------------- help

/// `GET /api/agent/help`: how a program uses this server. No key needed:
/// there is nothing secret in it.
pub async fn help(headers: HeaderMap) -> Response {
    let host = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.is_empty() && h.len() <= 100 && h.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)))
        .unwrap_or("f.local");
    let text = HELP.replace("{base}", &format!("http://{host}"));
    ([(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"))], text).into_response()
}

const HELP: &str = r#"HOME FILE SERVER - how a program (Claude Code or another agent) works with it

The server keeps the user's files at home. Use it when the user asks to back
something up, save, send or put files on the home server, or to look at or
fetch what is stored there.

KEY
  Every request carries the secret key the administrator made:
      Authorization: Bearer fsk_...
  Keep the key in a file and let curl read the header from it, so the key
  never shows up in a command line or in the conversation:
      curl -H @"<key file>" ...
  The key file made by the server's settings page holds exactly that header
  line. Never print the key. If a request answers 401, the key is wrong or
  was destroyed: stop and ask the user for a new key file.

ADDRESSES (paths are relative to the storage root, forward slashes)
  GET  {base}/api/agent/whoami
       What this key may do: "read only" or "read and create".
  GET  {base}/api/agent/list?path=<folder>
       Files and folders of one folder (empty path = the root). A folder
       comes with "size" (bytes) and "files" (their number) of everything
       inside it, folders below included; a folder counted for the first
       time has them a few seconds later.
  GET  {base}/api/agent/search?q=<words>
       Finds files and folders by name in the whole storage, the best first.
       Every word of q has to be in the name (the one on disk, the one people
       see, or the title); case does not matter, and neither does the alphabet:
       "smysl" finds a file called "Смысл" and "смысл" finds "smysl".
       Optional: &path=<folder> to look only inside it, &limit=<n> (100 by
       default, 500 at most).
       Answer: {"count": <all that matched>, "entries": [{"path", "name",
       "folder", "type", "size", "modified", "shown_as", "title"}]}.
       Use "path" of an entry for download, "folder" for list. Prefer this to
       walking folders with list when you look for something by name.
  POST {base}/api/agent/mkdir            JSON body: {"path": "Backups/site"}
       Creates the folder with missing parents. Fine if it exists.
  PUT  {base}/api/agent/upload?folder=<folder>&name=<file name>
       The request body is the file itself, any size (curl -T). The folder is
       created if missing. Optional: &title=...&description=...
       Answer: {"stored":true,"path":...,"name":...,"size":...,"sha256":...}
  GET  {base}/api/agent/download?path=<file>
       The file itself (HTTP Range works).
  POST {base}/api/agent/describe         JSON body: {"path":..., "title":..., "description":...}
       Title and description shown next to a file or folder.

  Percent-encode names in query strings (spaces become %20). Windows shells
  can damage non-ASCII text in curl arguments: encode such names yourself
  (UTF-8, then %XX), or keep the names you create ASCII.

HOW TO STORE A BACKUP OF A PROJECT
  If Node.js is at hand, the script tools/backup.mjs from the server's
  source repository (https://github.com/botoscope/home-file-server) does all
  of this in one command: node backup.mjs <folder>. By hand:
  1. Make ONE archive locally: <project>-<YYYY-MM-DD>-<HHMM>.zip
     Leave out what can be rebuilt (node_modules, target, dist, build, .venv,
     caches) unless the user asks for everything.
  2. Send it:
       bash:        curl -sS -H @"<key file>" -T "<archive>" "{base}/api/agent/upload?folder=Backups/<project>&name=<archive name>"
       PowerShell:  curl.exe -sS -H "@<key file>" -T "<archive>" "{base}/api/agent/upload?folder=Backups/<project>&name=<archive name>"
  3. Compare the "sha256" of the answer with the SHA-256 of the local file.
  4. Tell the user the path on the server and the size. Delete the local
     archive if it was only made for the upload.

RULES
  - On disk everything is named in Latin letters. A file or folder you name
    otherwise is stored under a Latin name, and people see your name on the
    page. Answers give "name" or "path" (on disk: use these in later
    requests) and "shown_as" (what people see). In "folder" of an upload
    and in mkdir you may give a folder by either name.
  - A name that is taken gets a suffix like " (1)"; the answer has the final name.
  - Everything you store is recorded on the server as done by the
    administrator through this key's name.
  - You cannot delete, rename or move anything, and cannot see users,
    settings or the journal. If that is needed, tell the user to do it on
    the server's page.
  - Error answers are JSON: {"error": "<code>", "message": "<what to do>"}.
"#;

// --------------------------------------------------------------- requests

/// `GET /api/agent/whoami`
pub async fn whoami(State(state): State<Shared>, headers: HeaderMap) -> AgentResult {
    let agent = agent(&state, &headers)?;
    Ok(Json(json!({
        "server": "home file server",
        "key_name": agent.name,
        "works_for": "the administrator",
        "access": if agent.can_write { "read and create" } else { "read only" },
        "may_create": agent.can_write,
        "never_allowed": "delete, rename, move",
    })))
}

/// `2026-01-05T18:30:00Z` from Unix seconds.
pub(crate) fn iso_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    path: String,
}

/// `GET /api/agent/list?path=..`
pub async fn list(State(state): State<Shared>, headers: HeaderMap, Query(query): Query<PathQuery>) -> AgentResult {
    agent(&state, &headers)?;
    let rel = clean_rel(&query.path)?;
    let root = state.root()?;
    let task_state = state.clone();
    let task_rel = rel.clone();
    let listing = tokio::task::spawn_blocking(move || files::list_dir(&task_state, &root, &task_rel))
        .await
        .map_err(ApiError::from)??;
    let all = listing["entries"].as_array().cloned().unwrap_or_default();
    let entries: Vec<Value> = all
        .iter()
        .take(LIST_MAX)
        .map(|e| {
            let is_dir = e["dir"].as_bool().unwrap_or(false);
            let mut item = json!({
                "name": e["name"],
                "type": if is_dir { "folder" } else { "file" },
                "modified": iso_utc(e["mtime"].as_i64().unwrap_or(0)),
            });
            // A folder has them when they are counted already: everything
            // inside it, with the folders below.
            if !e["size"].is_null() {
                item["size"] = e["size"].clone();
            }
            if is_dir && !e["files"].is_null() {
                item["files"] = e["files"].clone();
            }
            for (from, to) in [("title", "title"), ("desc", "description"), ("up_by", "uploaded_by"), ("via", "uploaded_through"), ("label", "shown_as")] {
                if e[from].as_str().is_some_and(|s| !s.is_empty()) {
                    item[to] = if e[from] == ADMIN_ACTOR { json!("the administrator") } else { e[from].clone() };
                }
            }
            item
        })
        .collect();
    let mut out = json!({ "path": rel, "count": all.len(), "entries": entries });
    if all.len() > LIST_MAX {
        out["note"] = json!(format!("Only the first {LIST_MAX} entries are shown."));
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    #[serde(default)]
    path: String,
    limit: Option<usize>,
}

const SEARCH_LIMIT: usize = 100;
const SEARCH_LIMIT_MAX: usize = 500;

/// `GET /api/agent/search?q=..&path=..&limit=..`
pub async fn search(State(state): State<Shared>, headers: HeaderMap, Query(query): Query<SearchQuery>) -> AgentResult {
    agent(&state, &headers)?;
    let words = crate::search::words(&query.q)?;
    let root = state.root()?;
    // The true spelling of the folder, as the listing gives it.
    let start = crate::access::real_rel(&root, &clean_rel(&query.path)?)?;
    if !abs(&root, &start).is_dir() {
        return Err(ApiError::not_found().into());
    }
    let limit = query.limit.unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
    let task_state = state.clone();
    let task_start = start.clone();
    let found = tokio::task::spawn_blocking(move || crate::search::run(&task_state, &task_start, &words, limit, &|_| false))
        .await
        .map_err(ApiError::from)??;
    let entries: Vec<Value> = found
        .hits
        .iter()
        .map(|hit| {
            let mut item = json!({
                "path": hit.path,
                "name": hit.name,
                "folder": hit.folder,
                "type": if hit.dir { "folder" } else { "file" },
                "modified": iso_utc(hit.mtime),
            });
            if !hit.dir {
                item["size"] = json!(hit.size);
            }
            if let Some(label) = hit.meta.label.as_deref().filter(|l| !l.is_empty()) {
                item["shown_as"] = json!(label);
            }
            if !hit.meta.title.is_empty() {
                item["title"] = json!(hit.meta.title);
            }
            if !hit.meta.description.is_empty() {
                item["description"] = json!(hit.meta.description);
            }
            item
        })
        .collect();
    let mut out = json!({ "query": query.q.trim(), "path": start, "count": found.total, "entries": entries });
    if found.total > found.hits.len() {
        out["note"] = json!(format!("Only the best {} of {} are shown. Make the query more exact or raise limit (up to {SEARCH_LIMIT_MAX}).", found.hits.len(), found.total));
    }
    if found.partial {
        out["partial"] = json!(true);
        out["note"] = json!("The storage is too large to look through all of it at once: search inside a folder with path=<folder>.");
    }
    Ok(Json(out))
}

/// Creates the folder and its missing parents; returns what was created.
async fn ensure_dirs(state: &Shared, agent: &Agent, rel: &str) -> Result<(String, Vec<String>), AgentError> {
    let root = state.root()?;
    let mut created = Vec::new();
    let mut path = String::new();
    for part in rel.split('/').filter(|part| !part.is_empty()) {
        let parent = path.clone();
        let direct = join_rel(&parent, part);
        match tokio::fs::metadata(abs(&root, &direct)).await {
            Ok(md) if md.is_dir() => {
                path = crate::access::real_rel(&root, &direct)?;
                continue;
            }
            Ok(_) => return Err(ApiError::new(StatusCode::CONFLICT, "is_file").into()),
            Err(_) => {}
        }
        // The program may name a folder the way people see it on the page.
        let by_label = db::children_meta(&state.db(), &parent)?
            .into_iter()
            .find(|(child, meta)| {
                meta.label.as_deref().is_some_and(|label| label.to_lowercase() == part.to_lowercase())
                    && abs(&root, child).is_dir()
            })
            .map(|(child, _)| child);
        if let Some(found) = by_label {
            path = found;
            continue;
        }
        // A new folder: a Latin name on disk, the given name on the page.
        let base = crate::access::latin_name(part);
        let mut name = base.clone();
        let mut number = 2;
        while abs(&root, &join_rel(&parent, &name)).exists() {
            name = format!("{base}-{number}");
            number += 1;
        }
        path = join_rel(&parent, &name);
        tokio::fs::create_dir(abs(&root, &path)).await?;
        let conn = state.db();
        db::delete_meta(&conn, &path)?;
        db::init_folder(&conn, &path, "admin", (name != part).then_some(part))?;
        db::add_log_via(&conn, ADMIN_ACTOR, &agent.name, "mkdir", &path, "");
        created.push(path.clone());
    }
    Ok((path, created))
}

#[derive(Deserialize)]
pub struct PathBody {
    #[serde(default)]
    path: String,
}

/// `POST /api/agent/mkdir` with `{"path": ".."}`
pub async fn mkdir(State(state): State<Shared>, headers: HeaderMap, Json(body): Json<PathBody>) -> AgentResult {
    let agent = agent(&state, &headers)?;
    agent.require_write()?;
    let rel = clean_rel(&body.path)?;
    if rel.is_empty() {
        return Err(ApiError::bad("bad_path").into());
    }
    let (path, created) = ensure_dirs(&state, &agent, &rel).await?;
    Ok(Json(json!({ "path": path, "created": !created.is_empty(), "new_folders": created })))
}

#[derive(Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    folder: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
}

/// `PUT /api/agent/upload?folder=..&name=..` with the raw file as the body.
pub async fn upload(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(query): Query<UploadQuery>,
    body: Body,
) -> AgentResult {
    let agent = agent(&state, &headers)?;
    agent.require_write()?;
    let dir = clean_rel(&query.folder)?;
    let name = query.name.trim().to_string();
    if !valid_name(&name) {
        return Err(ApiError::bad("bad_name").into());
    }
    let title = tidy(&query.title, TITLE_MAX);
    let description: String = query.description.trim().chars().take(DESCRIPTION_MAX).collect();
    // The folder as it is on disk (it may be named differently there).
    let (dir, _) = ensure_dirs(&state, &agent, &dir).await?;
    let target = UploadTarget {
        dir,
        name,
        mtime: None,
        id: None,
        actor: ADMIN_ACTOR.to_string(),
        via: Some(agent.name),
        hash: true,
    };
    let stored =
        files::receive_upload(&state, addr.ip().to_canonical(), UploadTrace::default(), target, &headers, body).await?;
    if !title.is_empty() || !description.is_empty() {
        db::set_meta_text(&state.db(), &stored.rel, &title, &description)?;
    }
    Ok(Json(json!({
        "stored": true,
        "path": stored.rel,
        "name": stored.name,
        "shown_as": stored.label,
        "size": stored.size,
        "sha256": stored.sha256.unwrap_or_default(),
    })))
}

/// `GET /api/agent/download?path=..`: the file, with Range support.
pub async fn download(State(state): State<Shared>, headers: HeaderMap, Query(query): Query<PathQuery>) -> Response {
    let checked = (|| -> Result<String, AgentError> {
        agent(&state, &headers)?;
        let rel = clean_rel(&query.path)?;
        if rel.is_empty() || abs(&state.root()?, &rel).is_dir() {
            return Err(ApiError::bad("is_folder").into());
        }
        Ok(rel)
    })();
    match checked {
        Ok(rel) => files::serve_trusted(&state, &rel, &headers).await,
        Err(e) => e.into_response(),
    }
}

#[derive(Deserialize)]
pub struct DescribeBody {
    #[serde(default)]
    path: String,
    title: Option<String>,
    description: Option<String>,
}

/// `POST /api/agent/describe`: title and description of a file or folder.
/// A field that is left out keeps its current text.
pub async fn describe(State(state): State<Shared>, headers: HeaderMap, Json(body): Json<DescribeBody>) -> AgentResult {
    let agent = agent(&state, &headers)?;
    agent.require_write()?;
    let rel = clean_rel(&body.path)?;
    if rel.is_empty() || !abs(&state.root()?, &rel).exists() {
        return Err(ApiError::not_found().into());
    }
    let conn = state.db();
    let current = db::get_meta(&conn, &rel)?.unwrap_or_default();
    let title = body.title.map(|t| t.trim().to_string()).unwrap_or(current.title);
    let description = body.description.map(|d| d.trim().to_string()).unwrap_or(current.description);
    if title.chars().count() > TITLE_MAX || description.chars().count() > DESCRIPTION_MAX {
        return Err(ApiError::bad("too_long").into());
    }
    db::set_meta_text(&conn, &rel, &title, &description)?;
    Ok(Json(json!({ "path": rel, "title": title, "description": description })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_798_293_793), "2026-12-26T14:03:13Z");
    }

    #[test]
    fn names_are_tidied() {
        assert_eq!(tidy("  Claude\u{7} Code \n", 40), "Claude Code");
        assert_eq!(tidy("abcdef", 3), "abc");
    }

    #[test]
    fn every_error_has_words() {
        for code in ["auth", "forbidden", "not_found", "bad_name", "bad_path", "is_folder", "is_file", "exists"] {
            assert!(!explain(code).contains("internal error"), "{code}");
        }
    }
}
