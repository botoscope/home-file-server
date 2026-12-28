//! JSON API: sign-in, first-run setup, file operations, metadata and the
//! admin pages (users, settings, journal).

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::Ordering;

use axum::extract::{ConnectInfo, Path as UrlPath, Query, State};
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::access::{self, Privacy};
use crate::auth::{
    self, Principal, Who, MIN_PASSWORD_LEN, MIN_PIN_LEN, P_ALL, P_DELETE, P_META, P_MKDIR, P_MOVE,
    P_RENAME,
};
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::files::{self, abs, clean_rel, is_protected, join_rel, name_of, valid_name};
use crate::mdns;
use crate::search;
use crate::state::{Shared, MAX_FAILS};
use crate::types;

const MAX_TITLE: usize = 200;
const MAX_DESCRIPTION: usize = 5000;
const MAX_USER_NAME: usize = 50;
/// Longest name of a folder as people see it (the name on disk is shorter).
const MAX_FOLDER_LABEL: usize = 200;
const MAX_SECRET: usize = 128;

/// Characters left as they are in a path segment of a direct link.
const LINK_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_').remove(b'~');

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

fn with_cookie(body: Value, cookie: &str) -> Response {
    let mut response = Json(body).into_response();
    if let Ok(value) = HeaderValue::from_str(cookie) {
        response.headers_mut().insert(SET_COOKIE, value);
    }
    response
}

pub async fn not_found() -> ApiError {
    ApiError::not_found()
}

// ------------------------------------------------------- state and sign-in

/// What the page needs to decide which screen to show.
pub async fn state(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let user = auth::from_headers(&state, &headers);
    let body = json!({
        "setup": state.setup_done(),
        "user": user.as_ref().map(|u| u.to_json()),
        "lock": state.lock_remaining(addr.ip().to_canonical()),
    });
    // Renew the cookie on every visit so the device stays signed in.
    match user.and_then(|_| auth::cookie_token(&headers)) {
        Some(token) => with_cookie(body, &auth::session_cookie(&token)),
        None => Json(body).into_response(),
    }
}

#[derive(Deserialize)]
pub struct SetupBody {
    password: String,
    root_dir: String,
}

/// First-run setup: super-password and storage folder.
pub async fn setup(State(state): State<Shared>, Json(body): Json<SetupBody>) -> ApiResult<Response> {
    if state.setup_done() {
        return Err(ApiError::new(StatusCode::CONFLICT, "already_setup"));
    }
    let length = body.password.chars().count();
    if !(MIN_PASSWORD_LEN..=MAX_SECRET).contains(&length) {
        return Err(ApiError::bad("weak_password"));
    }
    let root_input = body.root_dir;
    let root = tokio::task::spawn_blocking(move || files::prepare_root(&root_input)).await??;
    let password = body.password;
    let hash = tokio::task::spawn_blocking(move || auth::hash_secret(&password)).await?;

    let token = auth::new_token();
    {
        let conn = state.db();
        // Checked again under the lock: only the first request wins.
        if db::get_setting(&conn, "admin_hash")?.is_some() {
            return Err(ApiError::new(StatusCode::CONFLICT, "already_setup"));
        }
        db::set_setting(&conn, "admin_hash", &hash)?;
        db::set_setting(&conn, "root_dir", &root.to_string_lossy())?;
        db::create_session(&conn, &auth::token_hash(&token), None, true)?;
    }
    crate::log_info!("first-run setup done, storage folder: {}", root.display());
    state.set_root(root);
    state.mark_setup_done();
    Ok(with_cookie(json!({ "ok": true }), &auth::session_cookie(&token)))
}

#[derive(Deserialize)]
pub struct LoginBody {
    pin: String,
}

/// Sign-in by a single field: the typed secret tells who the person is.
pub async fn login(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<LoginBody>,
) -> ApiResult<Response> {
    if !state.setup_done() {
        return Err(ApiError::setup_required());
    }
    let ip = addr.ip().to_canonical();
    let attempt = state.begin_attempt(ip).map_err(ApiError::locked)?;

    let pin = body.pin;
    let length = pin.chars().count();
    let who = if (MIN_PIN_LEN..=MAX_SECRET).contains(&length) {
        let (admin_hash, users) = {
            let conn = state.db();
            (db::get_setting(&conn, "admin_hash")?.unwrap_or_default(), db::user_hashes(&conn)?)
        };
        tokio::task::spawn_blocking(move || auth::identify(&pin, &admin_hash, &users)).await?
    } else {
        None
    };

    let Some(who) = who else {
        return Err(match state.attempt_failed(ip, attempt) {
            Some(pause) => {
                crate::log_warn!("sign-in paused for {ip} after {MAX_FAILS} wrong attempts");
                ApiError::locked(pause)
            }
            None => ApiError::new(StatusCode::UNAUTHORIZED, "bad_pin").with("left", MAX_FAILS - attempt),
        });
    };
    state.attempt_succeeded(ip);

    let token = auth::new_token();
    let (user_id, is_admin) = match who {
        Who::Admin => (None, true),
        Who::User(id) => (Some(id), false),
    };
    db::create_session(&state.db(), &auth::token_hash(&token), user_id, is_admin)?;
    Ok(with_cookie(json!({ "ok": true }), &auth::session_cookie(&token)))
}

pub async fn logout(State(state): State<Shared>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(user) = auth::from_headers(&state, &headers) {
        db::delete_session(&state.db(), user.session_id)?;
    }
    Ok(with_cookie(json!({ "ok": true }), &auth::clear_cookie()))
}

// --------------------------------------------------------- file operations

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    path: String,
}

pub async fn list(
    State(state): State<Shared>,
    user: Principal,
    Query(query): Query<PathQuery>,
) -> ApiResult<Json<Value>> {
    let rel = access::resolve(&state, &user, &clean_rel(&query.path)?)?;
    let root = state.root()?;
    let task_state = state.clone();
    let task_rel = rel.clone();
    let mut listing = tokio::task::spawn_blocking(move || files::list_dir(&task_state, &root, &task_rel)).await??;

    let privacy = Privacy::load(&state)?;
    let conn = state.db();
    if let Some(entries) = listing["entries"].as_array_mut() {
        // Private folders of other people are not there for this person.
        entries.retain(|e| {
            let path = join_rel(&rel, e["name"].as_str().unwrap_or(""));
            !(e["dir"].as_bool().unwrap_or(false) && privacy.hides(&path, &user))
        });
        for entry in entries.iter_mut() {
            let Some(fields) = entry.as_object_mut() else { continue };
            let creator = fields.remove("creator").and_then(|v| v.as_str().map(String::from));
            let owner = fields.remove("private_of").and_then(|v| v.as_str().map(String::from));
            if !fields["dir"].as_bool().unwrap_or(false) {
                continue;
            }
            let path = join_rel(&rel, fields["name"].as_str().unwrap_or(""));
            // What other people keep private inside is not this person's
            // to know, not even as a number.
            for hidden in privacy.foreign_below(&path, &user) {
                let Some(inside) = state.index.total(hidden) else { continue };
                for (field, part) in [("size", inside.size), ("files", inside.files)] {
                    if let Some(whole) = fields[field].as_u64() {
                        fields.insert(field.into(), json!(whole.saturating_sub(part)));
                    }
                }
            }
            let (private, by, may_mark) = folder_flags(&conn, &user, &path, creator.as_deref(), owner.as_deref());
            fields.insert("private".into(), json!(private));
            fields.insert("private_by".into(), json!(by));
            fields.insert("can_private".into(), json!(may_mark));
        }
    }
    // The same about the open folder itself, for its properties.
    if !rel.is_empty() {
        let meta = db::get_meta(&conn, &rel)?.unwrap_or_default();
        let (private, by, may_mark) = folder_flags(&conn, &user, &rel, meta.creator.as_deref(), meta.private_of.as_deref());
        listing["own"] = json!({ "private": private, "private_by": by, "can_private": may_mark });
    }
    // Everything the open folder holds, without what other people keep
    // private in it.
    if let Some(mut whole) = state.index.total(&rel) {
        for hidden in privacy.foreign_below(&rel, &user) {
            if let Some(inside) = state.index.total(hidden) {
                whole.size = whole.size.saturating_sub(inside.size);
                whole.files = whole.files.saturating_sub(inside.files);
            }
        }
        listing["total"] = json!({ "size": whole.size, "files": whole.files });
    }
    // Names of the folders on the way, as people see them.
    let mut crumbs = Vec::new();
    let mut path = String::new();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        path = join_rel(&path, part);
        crumbs.push(db::get_meta(&conn, &path)?.and_then(|m| m.label));
    }
    listing["crumbs"] = json!(crumbs);
    listing["private"] = json!(privacy.covers(&rel));

    // How this person looks at the folder: their own order of the items
    // (each item is told its place) and the subfolders as a tree.
    let view = db::get_view(&conn, &user.who(), &rel)?;
    if view.custom {
        let places: std::collections::HashMap<&str, usize> = view.names.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
        for entry in listing["entries"].as_array_mut().into_iter().flatten() {
            let place = entry["name"].as_str().and_then(|n| places.get(n)).copied();
            entry["pos"] = json!(place);
        }
    }
    let tree = view.tree.unwrap_or(tree_default(&conn));
    listing["view"] = json!({ "custom": view.custom, "ordered": !view.names.is_empty(), "tree": tree });
    listing["page_size"] = json!(page_size(&conn));
    if tree {
        let mut rows = db::index_folders_below(&conn, &rel, BELOW_MAX + 1)?;
        listing["below_cut"] = json!(rows.len() > BELOW_MAX);
        rows.truncate(BELOW_MAX);
        let start = if rel.is_empty() { 0 } else { rel.len() + 1 };
        let below: Vec<Value> = rows
            .into_iter()
            .filter(|row| !privacy.hides(&row.path, &user))
            .map(|row| {
                let total = seen_total(&state, &privacy, &user, &row.path);
                json!({
                    "path": &row.path[start.min(row.path.len())..],
                    "label": row.label,
                    "size": total.map(|t| t.size),
                    "files": total.map(|t| t.files),
                    "mtime": row.mtime,
                    "private": row.private_of.is_some(),
                })
            })
            .collect();
        listing["below"] = json!(below);
    }
    Ok(Json(listing))
}

/// Most subfolders a listing shows as a tree; the deepest are left out.
const BELOW_MAX: usize = 2000;
/// Items of a folder on one page of the list, when nothing else is set.
const PAGE_SIZE: u32 = 100;
const PAGE_SIZE_MIN: u32 = 10;
const PAGE_SIZE_MAX: u32 = 1000;
/// Most folders the tree of folders is asked about at once.
const TREE_PATHS_MAX: usize = 300;
/// Most names in a person's own order of a folder.
const ORDER_MAX: usize = 50_000;

fn page_size(conn: &rusqlite::Connection) -> u32 {
    db::get_setting(conn, "page_size")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u32>().ok())
        .map_or(PAGE_SIZE, |n| n.clamp(PAGE_SIZE_MIN, PAGE_SIZE_MAX))
}

fn tree_default(conn: &rusqlite::Connection) -> bool {
    db::get_setting(conn, "tree_default").ok().flatten().as_deref() == Some("1")
}

/// What a folder holds as this person may know it: without what other
/// people keep private inside.
fn seen_total(state: &Shared, privacy: &Privacy, user: &Principal, path: &str) -> Option<crate::index::Total> {
    let mut whole = state.index.total(path)?;
    for hidden in privacy.foreign_below(path, user) {
        if let Some(inside) = state.index.total(hidden) {
            whole.size = whole.size.saturating_sub(inside.size);
            whole.files = whole.files.saturating_sub(inside.files);
        }
    }
    Some(whole)
}

#[derive(Deserialize)]
pub struct TreeBody {
    #[serde(default)]
    paths: Vec<String>,
}

/// `POST /api/tree` with `{"paths": [..]}`: the folders lying directly in
/// each of the folders asked about, for the tree of folders at the side.
/// A folder that is gone or hidden from this person is left out of the
/// answer. Read from the index, the disk is not touched.
pub async fn tree(State(state): State<Shared>, user: Principal, Json(body): Json<TreeBody>) -> ApiResult<Json<Value>> {
    if body.paths.len() > TREE_PATHS_MAX {
        return Err(ApiError::bad("bad_request"));
    }
    // A folder made a moment ago is in the index once the keeper is done.
    let waiting = state.clone();
    tokio::task::spawn_blocking(move || waiting.index.settle(files::LIST_WAIT)).await?;
    let privacy = Privacy::load(&state)?;
    let root = state.root()?;
    let mut levels = serde_json::Map::new();
    for asked in &body.paths {
        let Ok(clean) = clean_rel(asked) else { continue };
        let Ok(rel) = access::resolve(&state, &user, &clean) else { continue };
        if !abs(&root, &rel).is_dir() {
            continue;
        }
        let conn = state.db();
        let mut folders = Vec::new();
        for row in db::index_subfolders(&conn, &rel)? {
            if privacy.hides(&row.path, &user) {
                continue;
            }
            folders.push(json!({
                "name": name_of(&row.path),
                "label": row.label,
                "kids": row.kids,
                "private": row.private_of.is_some(),
            }));
        }
        levels.insert(asked.clone(), json!(folders));
    }
    Ok(Json(json!({ "levels": levels })))
}

#[derive(Deserialize)]
pub struct ViewBody {
    #[serde(default)]
    dir: String,
    /// Switches the person's own order on or off.
    custom: Option<bool>,
    /// The own order: every name of the folder, top to bottom.
    order: Option<Vec<String>>,
    /// Shows the subfolders as a tree, or not.
    tree: Option<bool>,
}

/// `POST /api/view`: how the signed-in person looks at a folder. Needs no
/// rights beyond being signed in: nothing on disk changes, and nobody else
/// sees it.
pub async fn view_set(State(state): State<Shared>, user: Principal, Json(body): Json<ViewBody>) -> ApiResult<Json<Value>> {
    let dir = access::resolve(&state, &user, &clean_rel(&body.dir)?)?;
    if !abs(&state.root()?, &dir).is_dir() {
        return Err(ApiError::not_found());
    }
    let conn = state.db();
    let who = user.who();
    let mut view = db::get_view(&conn, &who, &dir)?;
    if let Some(order) = body.order {
        if order.len() > ORDER_MAX || !order.iter().all(|n| valid_name(n)) {
            return Err(ApiError::bad("bad_request"));
        }
        let mut seen = std::collections::HashSet::new();
        view.names = order.into_iter().filter(|n| seen.insert(n.clone())).collect();
    }
    if let Some(custom) = body.custom {
        view.custom = custom;
    }
    if let Some(tree) = body.tree {
        view.tree = Some(tree);
    }
    db::set_view(&conn, &who, &dir, &view)?;
    Ok(ok())
}

#[derive(Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    q: String,
    /// Folder to look in; empty: the whole storage.
    #[serde(default)]
    path: String,
    limit: Option<usize>,
}

const SEARCH_LIMIT: usize = 50;
const SEARCH_LIMIT_MAX: usize = 200;

/// `GET /api/search?q=..`: files and folders by name, in everything this
/// person may see.
pub async fn search(State(state): State<Shared>, user: Principal, Query(query): Query<SearchQuery>) -> ApiResult<Json<Value>> {
    let words = search::words(&query.q)?;
    let start = access::resolve(&state, &user, &clean_rel(&query.path)?)?;
    let privacy = Privacy::load(&state)?;
    let root = state.root()?;
    if !abs(&root, &start).is_dir() {
        return Err(ApiError::not_found());
    }
    let limit = query.limit.unwrap_or(SEARCH_LIMIT).clamp(1, SEARCH_LIMIT_MAX);
    let task_state = state.clone();
    let found = tokio::task::spawn_blocking(move || {
        // What lies in private folders of other people is not shown.
        search::run(&task_state, &start, &words, limit, &|path| privacy.hides(path, &user))
    })
    .await??;
    Ok(Json(json!({
        "hits": found.hits.iter().map(search::Hit::for_page).collect::<Vec<_>>(),
        "total": found.total,
        "partial": found.partial,
    })))
}

/// What the page needs to know about a folder: is it marked private, whose
/// it is when not the viewer's own (the administrator sees all), and may
/// the viewer change the mark.
fn folder_flags(
    conn: &rusqlite::Connection,
    user: &Principal,
    path: &str,
    creator: Option<&str>,
    owner: Option<&str>,
) -> (bool, Option<String>, bool) {
    let who = user.who();
    let by = match owner {
        Some(owner) if owner != who => Some(owner_name(conn, owner)),
        _ => None,
    };
    let may_mark = !is_protected(path)
        && (user.is_admin || (creator == Some(who.as_str()) && owner.map_or(true, |o| o == who)));
    (owner.is_some(), by, may_mark)
}

/// Display name of the owner of a private folder (`admin` or `u<id>`).
fn owner_name(conn: &rusqlite::Connection, owner: &str) -> String {
    match owner.strip_prefix('u').and_then(|id| id.parse::<i64>().ok()) {
        Some(id) => db::user_name(conn, id).ok().flatten().unwrap_or_default(),
        None => auth::ADMIN_ACTOR.to_string(),
    }
}

/// The name of a folder as a person typed it: any language, no control
/// characters. It is kept in the database; the disk gets `access::latin_name`.
fn clean_label(raw: &str) -> ApiResult<String> {
    let label = raw.trim();
    if label.is_empty() || label.chars().count() > MAX_FOLDER_LABEL || label.chars().any(char::is_control) {
        return Err(ApiError::bad("bad_name"));
    }
    Ok(label.to_string())
}

#[derive(Deserialize)]
pub struct MkdirBody {
    #[serde(default)]
    dir: String,
    name: String,
}

pub async fn mkdir(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<MkdirBody>,
) -> ApiResult<Json<Value>> {
    user.require(P_MKDIR)?;
    let dir = access::resolve(&state, &user, &clean_rel(&body.dir)?)?;
    let label = clean_label(&body.name)?;
    let root = state.root()?;
    if !abs(&root, &dir).is_dir() {
        return Err(ApiError::not_found());
    }
    // The disk gets a short Latin name. A name that is taken gets a number,
    // silently: people tell folders apart by the name they typed.
    let base = access::latin_name(&label);
    let mut name = base.clone();
    let mut number = 2;
    while abs(&root, &join_rel(&dir, &name)).exists() {
        if number > 9999 {
            return Err(ApiError::exists());
        }
        let stem: String = base.chars().take(access::LATIN_NAME_MAX - 5).collect();
        name = format!("{}-{number}", stem.trim_end_matches(['.', ' ']));
        number += 1;
    }
    let rel = join_rel(&dir, &name);
    tokio::fs::create_dir(abs(&root, &rel)).await?;
    let shown = (label != name).then_some(label.as_str());
    let conn = state.db();
    // A row left by an older item with the same path must not leak in.
    db::delete_meta(&conn, &rel)?;
    db::init_folder(&conn, &rel, &user.who(), shown)?;
    db::add_log(&conn, user.actor(), "mkdir", &rel, shown.unwrap_or(""));
    Ok(Json(json!({ "name": name, "label": shown })))
}

#[derive(Deserialize)]
pub struct RenameBody {
    path: String,
    name: String,
}

pub async fn rename(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<RenameBody>,
) -> ApiResult<Json<Value>> {
    user.require(P_RENAME)?;
    let old = access::resolve_for_change(&state, &user, &clean_rel(&body.path)?)?;
    let new_name = body.name.trim();
    if old.is_empty() {
        return Err(ApiError::bad("bad_name"));
    }
    if is_protected(&old) {
        return Err(ApiError::protected());
    }
    // A folder keeps its name on disk for good: renaming changes only the
    // name people see.
    if abs(&state.root()?, &old).is_dir() {
        let label = clean_label(new_name)?;
        let shown = (label != name_of(&old)).then_some(label.as_str());
        let conn = state.db();
        db::set_label(&conn, &old, shown)?;
        db::add_log(&conn, user.actor(), "rename", &old, &label);
        return Ok(ok());
    }
    if !valid_name(new_name) {
        return Err(ApiError::bad("bad_name"));
    }
    // A file is renamed on disk too (the extension decides how it opens),
    // under the Latin form of the new name.
    let mut disk_name = access::latin_file_name(new_name);
    let parent = db::parent_of(&old).to_string();
    let root = state.root()?;
    let source = abs(&root, &old);
    if !source.exists() {
        return Err(ApiError::not_found());
    }
    // A change of letter case only points at the same item on Windows.
    let same_item = |name: &str| name_of(&old).to_lowercase() == name.to_lowercase();
    if !same_item(&disk_name) && abs(&root, &join_rel(&parent, &disk_name)).exists() {
        // The name people would see is taken: refuse. Taken only in its
        // Latin form (another file shows a different name): add a number
        // on disk and say nothing.
        let shown_taken = db::children_meta(&state.db(), &parent)?.into_iter().any(|(path, meta)| {
            path != old && meta.label.as_deref().unwrap_or(name_of(&path)).to_lowercase() == new_name.to_lowercase()
        });
        if new_name == disk_name || shown_taken {
            return Err(ApiError::exists());
        }
        let (stem, ext) = match disk_name.rfind('.') {
            Some(at) if at > 0 => (disk_name[..at].to_string(), disk_name[at..].to_string()),
            _ => (disk_name.clone(), String::new()),
        };
        let mut number = 1;
        while !same_item(&disk_name) && abs(&root, &join_rel(&parent, &disk_name)).exists() {
            disk_name = format!("{stem} ({number}){ext}");
            number += 1;
        }
    }
    let new = join_rel(&parent, &disk_name);
    if new != old {
        tokio::fs::rename(&source, abs(&root, &new)).await?;
    }
    let conn = state.db();
    db::rename_meta(&conn, &old, &new)?;
    db::set_label(&conn, &new, (new_name != disk_name).then_some(new_name))?;
    db::add_log(&conn, user.actor(), "rename", &old, new_name);
    Ok(ok())
}

#[derive(Deserialize)]
pub struct MoveBody {
    paths: Vec<String>,
    #[serde(default)]
    dest: String,
}

fn item_error(path: &str, error: ApiError) -> Value {
    json!({ "path": path, "error": error.code })
}

pub async fn move_items(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<MoveBody>,
) -> ApiResult<Json<Value>> {
    user.require(P_MOVE)?;
    let dest = access::resolve(&state, &user, &clean_rel(&body.dest)?)?;
    let root = state.root()?;
    if !abs(&root, &dest).is_dir() {
        return Err(ApiError::not_found());
    }
    let mut moved = 0;
    let mut errors = Vec::new();
    for raw in &body.paths {
        match move_one(&state, &user, &root, raw, &dest).await {
            Ok(()) => moved += 1,
            Err(e) => errors.push(item_error(raw, e)),
        }
    }
    Ok(Json(json!({ "done": moved, "errors": errors })))
}

async fn move_one(state: &Shared, user: &Principal, root: &Path, raw: &str, dest: &str) -> ApiResult<()> {
    let old = access::resolve_for_change(state, user, &clean_rel(raw)?)?;
    if old.is_empty() {
        return Err(ApiError::bad("bad_path"));
    }
    if is_protected(&old) {
        return Err(ApiError::protected());
    }
    if db::parent_of(&old) == dest {
        return Err(ApiError::bad("same_place"));
    }
    // A folder cannot be moved into itself or into its own subfolder.
    let lower_old = old.to_lowercase();
    let lower_dest = dest.to_lowercase();
    if lower_dest == lower_old || lower_dest.starts_with(&format!("{lower_old}/")) {
        return Err(ApiError::bad("into_itself"));
    }
    let new = join_rel(dest, name_of(&old));
    let source = abs(root, &old);
    let target = abs(root, &new);
    if !source.exists() {
        return Err(ApiError::not_found());
    }
    if target.exists() {
        return Err(ApiError::exists());
    }
    tokio::fs::rename(&source, &target).await?;
    let conn = state.db();
    db::rename_meta(&conn, &old, &new)?;
    db::add_log(&conn, user.actor(), "move", &old, &new);
    Ok(())
}

#[derive(Deserialize)]
pub struct DeleteBody {
    paths: Vec<String>,
}

pub async fn delete_items(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<DeleteBody>,
) -> ApiResult<Json<Value>> {
    user.require(P_DELETE)?;
    let root = state.root()?;
    let mut deleted = 0;
    let mut errors = Vec::new();
    for raw in &body.paths {
        match delete_one(&state, &user, &root, raw).await {
            Ok(()) => deleted += 1,
            Err(e) => errors.push(item_error(raw, e)),
        }
    }
    Ok(Json(json!({ "done": deleted, "errors": errors })))
}

async fn delete_one(state: &Shared, user: &Principal, root: &Path, raw: &str) -> ApiResult<()> {
    let rel = access::resolve_for_change(state, user, &clean_rel(raw)?)?;
    if rel.is_empty() {
        return Err(ApiError::bad("bad_path"));
    }
    if is_protected(&rel) {
        return Err(ApiError::protected());
    }
    let target = abs(root, &rel);
    let is_dir = tokio::task::spawn_blocking(move || -> std::io::Result<bool> {
        let md = std::fs::symlink_metadata(&target)?;
        if md.is_dir() {
            std::fs::remove_dir_all(&target)?;
        } else {
            std::fs::remove_file(&target)?;
        }
        Ok(md.is_dir())
    })
    .await??;
    let conn = state.db();
    db::delete_meta(&conn, &rel)?;
    db::add_log(&conn, user.actor(), "delete", &rel, if is_dir { "dir" } else { "" });
    Ok(())
}

// ---------------------------------------------------------------- metadata

#[derive(Deserialize)]
pub struct MetaBody {
    path: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    desc: String,
}

pub async fn set_meta(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<MetaBody>,
) -> ApiResult<Json<Value>> {
    user.require(P_META)?;
    let rel = access::resolve(&state, &user, &clean_rel(&body.path)?)?;
    if rel.is_empty() {
        return Err(ApiError::bad("bad_path"));
    }
    let title = body.title.trim();
    let description = body.desc.trim();
    if title.chars().count() > MAX_TITLE || description.chars().count() > MAX_DESCRIPTION {
        return Err(ApiError::bad("too_long"));
    }
    let root = state.root()?;
    if !abs(&root, &rel).exists() {
        return Err(ApiError::not_found());
    }
    db::set_meta_text(&state.db(), &rel, title, description)?;
    Ok(ok())
}

#[derive(Deserialize)]
pub struct PrivateBody {
    path: String,
    private: bool,
}

/// `POST /api/private`: makes a folder private or open again. A person can
/// do it with a folder they created, the administrator with any folder.
/// The one who marks it becomes its owner.
pub async fn set_private(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<PrivateBody>,
) -> ApiResult<Json<Value>> {
    let rel = access::resolve(&state, &user, &clean_rel(&body.path)?)?;
    if rel.is_empty() || is_protected(&rel) {
        return Err(ApiError::protected());
    }
    if !abs(&state.root()?, &rel).is_dir() {
        return Err(ApiError::not_found());
    }
    let who = user.who();
    let conn = state.db();
    let meta = db::get_meta(&conn, &rel)?.unwrap_or_default();
    let own = meta.creator.as_deref() == Some(&who) && meta.private_of.as_deref().map_or(true, |o| o == who);
    if !user.is_admin && !own {
        return Err(ApiError::forbidden());
    }
    if meta.private_of.is_some() != body.private || (body.private && meta.private_of.as_deref() != Some(&who)) {
        db::set_private(&conn, &rel, body.private.then_some(who.as_str()))?;
        db::add_log(&conn, user.actor(), if body.private { "private_on" } else { "private_off" }, &rel, "");
    }
    Ok(ok())
}

#[derive(Deserialize)]
pub struct ListenQuery {
    #[serde(default)]
    dir: String,
}

/// `GET /api/listen?dir=..`: where the signed-in person stopped listening
/// in this folder. Every person has their own position, on any device.
pub async fn listen_get(
    State(state): State<Shared>,
    user: Principal,
    Query(query): Query<ListenQuery>,
) -> ApiResult<Json<Value>> {
    let dir = access::resolve(&state, &user, &clean_rel(&query.dir)?)?;
    let found = db::get_listen(&state.db(), &user.who(), &dir)?;
    Ok(Json(match found {
        Some((file, position)) => json!({ "file": file, "position": position }),
        None => json!({ "file": null, "position": 0 }),
    }))
}

#[derive(Deserialize)]
pub struct ListenBody {
    #[serde(default)]
    dir: String,
    file: String,
    #[serde(default)]
    position: f64,
}

/// `POST /api/listen`: remembers the file and the second. Needs no rights
/// beyond being signed in: it is the person's own bookmark, not a change
/// of the files.
pub async fn listen_set(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<ListenBody>,
) -> ApiResult<Json<Value>> {
    let dir = access::resolve(&state, &user, &clean_rel(&body.dir)?)?;
    if !valid_name(&body.file) {
        return Err(ApiError::bad("bad_name"));
    }
    if !body.position.is_finite() || body.position < 0.0 {
        return Err(ApiError::bad("bad_request"));
    }
    let root = state.root()?;
    if !abs(&root, &dir).join(&body.file).is_file() {
        return Err(ApiError::not_found());
    }
    db::set_listen(&state.db(), &user.who(), &dir, &body.file, body.position)?;
    Ok(ok())
}

/// Looks into the beginning of a file to say what it really is.
/// Used by the "i" button of files with an unknown type.
pub async fn probe(
    State(state): State<Shared>,
    user: Principal,
    Query(query): Query<PathQuery>,
) -> ApiResult<Json<Value>> {
    let rel = access::resolve(&state, &user, &clean_rel(&query.path)?)?;
    if rel.is_empty() {
        return Err(ApiError::not_found());
    }
    let root = state.root()?;
    let mut file = tokio::fs::File::open(abs(&root, &rel)).await?;
    let md = file.metadata().await?;
    if md.is_dir() {
        return Err(ApiError::not_found());
    }
    let mut sample = vec![0u8; 8192];
    let read = files::read_up_to(&mut file, &mut sample).await?;
    let found = types::sniff(&sample[..read]);
    Ok(Json(json!({
        "ext": types::ext_of(name_of(&rel)),
        "size": md.len(),
        "mime": found.as_ref().map(|s| s.mime).unwrap_or(types::OCTET_STREAM),
        "sniff": found.as_ref().map(|s| s.code),
        "sniff_ext": found.as_ref().map(|s| s.ext).filter(|e| !e.is_empty()),
    })))
}

/// Direct link to a file for an external player: works without the cookie.
pub async fn link(
    State(state): State<Shared>,
    user: Principal,
    Query(query): Query<PathQuery>,
) -> ApiResult<Json<Value>> {
    let rel = access::resolve(&state, &user, &clean_rel(&query.path)?)?;
    let root = state.root()?;
    if rel.is_empty() || !abs(&root, &rel).is_file() {
        return Err(ApiError::not_found());
    }
    let encoded: Vec<String> = rel
        .split('/')
        .map(|part| utf8_percent_encode(part, LINK_SET).to_string())
        .collect();
    let signature = auth::link_signature(&state, user.session_id, &rel);
    Ok(Json(json!({
        "url": format!("/f/{}?u={}&k={}", encoded.join("/"), user.session_id, signature),
    })))
}

// ------------------------------------------------------------ admin: users

fn clean_user_name(raw: &str) -> ApiResult<String> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > MAX_USER_NAME || name.starts_with('@') {
        return Err(ApiError::bad("bad_user_name"));
    }
    Ok(name.to_string())
}

fn check_pin(pin: &str) -> ApiResult<()> {
    if (MIN_PIN_LEN..=MAX_SECRET).contains(&pin.chars().count()) {
        Ok(())
    } else {
        Err(ApiError::bad("pin_short"))
    }
}

/// A PIN must point at exactly one person, so it cannot repeat another
/// user's PIN or the super-password.
async fn pin_is_free(state: &Shared, pin: &str, except_user: Option<i64>) -> ApiResult<bool> {
    let (admin_hash, mut users) = {
        let conn = state.db();
        (db::get_setting(&conn, "admin_hash")?.unwrap_or_default(), db::user_hashes(&conn)?)
    };
    users.retain(|(id, _)| Some(*id) != except_user);
    let pin = pin.to_string();
    let taken = tokio::task::spawn_blocking(move || auth::identify(&pin, &admin_hash, &users)).await?;
    Ok(taken.is_none())
}

fn name_is_free(state: &Shared, name: &str, except_user: Option<i64>) -> ApiResult<bool> {
    let lower = name.to_lowercase();
    let users = db::list_users(&state.db())?;
    Ok(!users.iter().any(|u| Some(u.id) != except_user && u.name.to_lowercase() == lower))
}

pub async fn users_list(State(state): State<Shared>, user: Principal) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let users: Vec<Value> = db::list_users(&state.db())?
        .into_iter()
        .map(|u| json!({ "id": u.id, "name": u.name, "perms": u.perms, "created_at": u.created_at }))
        .collect();
    Ok(Json(json!({ "users": users })))
}

#[derive(Deserialize)]
pub struct UserBody {
    name: Option<String>,
    pin: Option<String>,
    perms: Option<u32>,
}

pub async fn user_create(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<UserBody>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let name = clean_user_name(body.name.as_deref().unwrap_or(""))?;
    let pin = body.pin.unwrap_or_default();
    check_pin(&pin)?;
    if !name_is_free(&state, &name, None)? {
        return Err(ApiError::bad("user_name_taken"));
    }
    if !pin_is_free(&state, &pin, None).await? {
        return Err(ApiError::bad("pin_taken"));
    }
    let hash = tokio::task::spawn_blocking(move || auth::hash_secret(&pin)).await?;
    let id = db::insert_user(&state.db(), &name, &hash, body.perms.unwrap_or(0) & P_ALL)?;
    crate::log_info!("user created: {name}");
    Ok(Json(json!({ "id": id })))
}

pub async fn user_update(
    State(state): State<Shared>,
    user: Principal,
    UrlPath(id): UrlPath<i64>,
    Json(body): Json<UserBody>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if !db::user_exists(&state.db(), id)? {
        return Err(ApiError::not_found());
    }
    let name = match body.name.as_deref() {
        Some(raw) => {
            let name = clean_user_name(raw)?;
            if !name_is_free(&state, &name, Some(id))? {
                return Err(ApiError::bad("user_name_taken"));
            }
            Some(name)
        }
        None => None,
    };
    let hash = match body.pin.filter(|p| !p.is_empty()) {
        Some(pin) => {
            check_pin(&pin)?;
            if !pin_is_free(&state, &pin, Some(id)).await? {
                return Err(ApiError::bad("pin_taken"));
            }
            Some(tokio::task::spawn_blocking(move || auth::hash_secret(&pin)).await?)
        }
        None => None,
    };
    db::update_user(&state.db(), id, name.as_deref(), hash.as_deref(), body.perms.map(|p| p & P_ALL))?;
    Ok(ok())
}

pub async fn user_delete(
    State(state): State<Shared>,
    user: Principal,
    UrlPath(id): UrlPath<i64>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    db::delete_user(&state.db(), id)?;
    Ok(ok())
}

// --------------------------------------------------------- admin: settings

fn local_addresses() -> Vec<String> {
    let mut list: Vec<String> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(v4) if !v4.is_link_local() => Some(v4.to_string()),
            _ => None,
        })
        .collect();
    list.sort();
    list.dedup();
    list
}

pub async fn settings_get(State(state): State<Shared>, user: Principal) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    // Read before the database is taken below: it takes the database itself.
    let mailbox = crate::mailbox::settings_json(&state);
    let conn = state.db();
    Ok(Json(json!({
        "root_dir": db::get_setting(&conn, "root_dir")?.unwrap_or_default(),
        "mdns_name": db::get_setting(&conn, "mdns_name")?.unwrap_or_else(|| mdns::DEFAULT_NAME.to_string()),
        "port": state.port.load(Ordering::Relaxed),
        "addresses": local_addresses(),
        "mailbox": mailbox,
        "page_size": page_size(&conn),
        "page_size_min": PAGE_SIZE_MIN,
        "page_size_max": PAGE_SIZE_MAX,
        "tree_default": tree_default(&conn),
    })))
}

#[derive(Deserialize)]
pub struct SettingsBody {
    root_dir: Option<String>,
    mdns_name: Option<String>,
    /// Items of a folder on one page of the list.
    page_size: Option<u32>,
    /// Subfolders are shown as a tree where a person has not chosen.
    tree_default: Option<bool>,
}

pub async fn settings_set(
    State(state): State<Shared>,
    user: Principal,
    Json(body): Json<SettingsBody>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    if let Some(input) = body.root_dir {
        let root = tokio::task::spawn_blocking(move || files::prepare_root(&input)).await??;
        db::set_setting(&state.db(), "root_dir", &root.to_string_lossy())?;
        crate::log_info!("storage folder changed to {}", root.display());
        state.set_root(root);
    }
    if let Some(raw) = body.mdns_name {
        let name = raw.trim().to_lowercase();
        if !mdns::valid_name(&name) {
            return Err(ApiError::bad("bad_hostname"));
        }
        db::set_setting(&state.db(), "mdns_name", &name)?;
        state.mdns.lock().unwrap_or_else(|e| e.into_inner()).rename(&name);
    }
    if let Some(size) = body.page_size {
        if !(PAGE_SIZE_MIN..=PAGE_SIZE_MAX).contains(&size) {
            return Err(ApiError::bad("bad_page_size"));
        }
        db::set_setting(&state.db(), "page_size", &size.to_string())?;
    }
    if let Some(tree) = body.tree_default {
        db::set_setting(&state.db(), "tree_default", if tree { "1" } else { "0" })?;
    }
    Ok(ok())
}

// ---------------------------------------------------------- admin: journal

#[derive(Deserialize)]
pub struct LogQuery {
    #[serde(default)]
    before: i64,
}

pub async fn log_list(
    State(state): State<Shared>,
    user: Principal,
    Query(query): Query<LogQuery>,
) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    const PAGE: usize = 100;
    let mut rows = db::list_log(&state.db(), query.before, PAGE as i64 + 1)?;
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|r| {
            json!({
                "id": r.id, "ts": r.ts, "actor": r.actor, "via": r.via,
                "action": r.action, "path": r.path, "detail": r.detail,
            })
        })
        .collect();
    Ok(Json(json!({ "items": items, "more": more })))
}
