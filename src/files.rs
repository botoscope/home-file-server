//! Work with the storage folder: path checks, listing, streamed upload and
//! file download with HTTP Range support.

use std::collections::HashSet;
use std::io::{self, SeekFrom};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::Body;
use axum::extract::{ConnectInfo, Extension, Path as UrlPath, Query, Request, State};
use axum::http::header::{
    ACCEPT_RANGES, CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE,
    CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, IF_NONE_MATCH, IF_RANGE, RANGE,
    X_CONTENT_TYPE_OPTIONS,
};
use axum::http::header::USER_AGENT;
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, BufWriter};
use tokio_util::io::ReaderStream;

use crate::auth::{self, Principal, P_UPLOAD};
use crate::db;
use crate::error::{ApiError, ApiResult, ErrorCode};
use crate::state::{random_bytes, to_hex, AppState, Shared};
use crate::types::{self, Kind};

/// The folder that always exists in the root and cannot be removed.
pub const DEFAULT_DIR: &str = "Default";

/// Prefix of the temporary files written while an upload is in progress.
pub const TEMP_PREFIX: &str = ".~fsup-";

/// Leftover temporary files older than this are removed during listing.
const TEMP_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

const UPLOAD_BUFFER: usize = 1024 * 1024;
const DOWNLOAD_CHUNK: usize = 256 * 1024;

/// Characters kept as they are in `filename*=` of Content-Disposition.
const FILENAME_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');

// ------------------------------------------------------------------- paths

/// Checks one path component against the Windows naming rules.
pub fn valid_name(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    if name.encode_utf16().count() > 255 {
        return false;
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return false;
    }
    if name
        .chars()
        .any(|c| (c as u32) < 0x20 || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return false;
    }
    if name.starts_with(TEMP_PREFIX) {
        return false;
    }
    const RESERVED: [&str; 22] = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    !RESERVED.contains(&stem.as_str())
}

/// Normalises a relative path that came from a client: `/` separators, no
/// empty parts, every component a valid name. This is what keeps requests
/// inside the storage folder (no `..`, no drive letters, no backslashes).
pub fn clean_rel(path: &str) -> ApiResult<String> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        if part.is_empty() {
            continue;
        }
        if !valid_name(part) {
            return Err(ApiError::bad("bad_path"));
        }
        parts.push(part);
    }
    Ok(parts.join("/"))
}

pub fn abs(root: &Path, rel: &str) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
    }
    path
}

pub fn join_rel(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

pub fn name_of(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// True for the root `Default` folder, which cannot be renamed, moved or deleted.
pub fn is_protected(rel: &str) -> bool {
    rel.eq_ignore_ascii_case(DEFAULT_DIR)
}

/// Splits `photo.jpg` into `photo` and `.jpg`.
fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(idx) if idx > 0 => (&name[..idx], &name[idx..]),
        _ => (name, ""),
    }
}

/// Validates a storage folder chosen by the admin, creates it if needed and
/// makes sure the `Default` folder is there.
pub fn prepare_root(input: &str) -> ApiResult<PathBuf> {
    let trimmed = input.trim().trim_matches('"');
    let path = PathBuf::from(trimmed);
    if trimmed.is_empty() || !path.is_absolute() {
        return Err(ApiError::bad("bad_root"));
    }
    let check = || -> io::Result<()> {
        std::fs::create_dir_all(&path)?;
        std::fs::create_dir_all(path.join(DEFAULT_DIR))?;
        // The folder must be writable for the account the server runs under.
        let probe = path.join(format!("{TEMP_PREFIX}probe"));
        std::fs::write(&probe, b"")?;
        std::fs::remove_file(&probe)
    };
    check().map_err(|e| {
        crate::log_warn!("storage folder {} is not usable: {e}", path.display());
        ApiError::bad("bad_root")
    })?;
    Ok(path)
}

fn unix_secs(time: io::Result<SystemTime>) -> i64 {
    time.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ----------------------------------------------------------------- listing

/// After a change made through the server a listing waits this long at
/// most for the totals of the folders to follow it.
pub const LIST_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Lists a folder straight from disk and attaches the stored metadata.
/// Runs on a blocking thread.
pub fn list_dir(state: &AppState, root: &Path, rel: &str) -> ApiResult<Value> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

    if rel.is_empty() {
        if let Err(e) = std::fs::create_dir_all(root.join(DEFAULT_DIR)) {
            crate::log_warn!("storage folder {} is not available: {e}", root.display());
            return Err(ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "root_unavailable"));
        }
    }
    // Right after an upload or a delete the totals of the folders follow.
    state.index.settle(LIST_WAIT);
    let dir = abs(root, rel);
    let reader = std::fs::read_dir(&dir)?;
    let metas = db::children_meta(&state.db(), rel)?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut entries = Vec::new();
    // What lies directly in this folder, to compare with what was counted.
    let (mut own_size, mut own_files, mut uncounted) = (0u64, 0u64, false);
    for entry in reader.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(md) = entry.metadata() else { continue };
        if name.starts_with(TEMP_PREFIX) {
            let age = md.modified().ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a > TEMP_MAX_AGE) {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }
        if md.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            continue;
        }
        let path = join_rel(rel, &name);
        let (kind, mime) = if md.is_dir() { (Kind::Folder, "") } else { types::classify(&name) };
        let meta = metas.get(&path).cloned().unwrap_or_default();
        // A folder: the size and the number of files of everything in it,
        // when they are counted already (see index.rs).
        let total = if md.is_dir() { state.index.total(&path) } else { None };
        if md.is_dir() {
            uncounted |= total.is_none();
        } else if md.is_file() {
            own_size += md.len();
            own_files += 1;
        }
        entries.push(json!({
            "name": name,
            "dir": md.is_dir(),
            "size": if md.is_dir() { json!(total.map(|t| t.size)) } else { json!(md.len()) },
            "files": total.map(|t| t.files),
            "mtime": unix_secs(md.modified()),
            "ctime": unix_secs(md.created()),
            "kind": kind.as_str(),
            "mime": mime,
            "title": meta.title,
            "desc": meta.description,
            "up_at": meta.uploaded_at,
            "up_by": meta.uploaded_by,
            "via": meta.via,
            "label": meta.label,
            // For the caller only: taken out before the answer leaves.
            "creator": meta.creator,
            "private_of": meta.private_of,
        }));
        seen.insert(path);
    }

    // Files copied in or taken away behind the server's back show here.
    state.index.seen(rel, own_size, own_files, !uncounted);

    // Metadata of items that disappeared from disk is dropped.
    let gone: Vec<String> = metas.keys().filter(|p| !seen.contains(*p)).cloned().collect();
    if !gone.is_empty() {
        db::prune_children(&state.db(), &gone)?;
    }

    let own = if rel.is_empty() { None } else { db::get_meta(&state.db(), rel)? };
    let own = own.unwrap_or_default();
    Ok(json!({
        "path": rel,
        "title": own.title,
        "desc": own.description,
        "entries": entries,
    }))
}

// ------------------------------------------------------------------ upload

#[derive(Deserialize)]
pub struct UploadQuery {
    #[serde(default)]
    dir: String,
    name: String,
    /// Last-modified time of the original file, milliseconds since the epoch.
    /// Kept as text: a strange value must not make the whole upload fail.
    mtime: Option<String>,
    /// Made up by the page, to ask later why this upload failed.
    id: Option<String>,
}

/// Removes the temporary file if the upload does not finish, including the
/// case when the client drops the connection and the handler is cancelled.
struct TempGuard(Option<PathBuf>);

impl Drop for TempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Leaves a line in the server log when an upload ends before the whole file
/// has arrived, whichever way the request ends (an error in the body stream
/// or the request being dropped together with a closed connection).
struct UploadNote {
    state: Shared,
    trace: UploadTrace,
    id: Option<String>,
    name: String,
    who: String,
    from: IpAddr,
    expected: Option<u64>,
    received: u64,
    code: &'static str,
    reason: String,
    finished: bool,
}

impl Drop for UploadNote {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let expected = match self.expected {
            Some(n) => n.to_string(),
            None => "an unknown number".to_string(),
        };
        crate::log_warn!(
            "upload of \"{}\" by {} from {} stopped at {} of {} bytes: {}",
            self.name,
            self.who,
            self.from,
            self.received,
            expected,
            self.reason
        );
        self.trace.0.store(true, Ordering::Relaxed);
        if let Some(id) = &self.id {
            self.state.note_upload_failure(id, self.code, self.received);
        }
    }
}

/// Set by the upload handler once it has written its own log line, so that
/// the middleware around it does not write a second one.
#[derive(Clone, Default)]
pub struct UploadTrace(Arc<AtomicBool>);

#[derive(Deserialize)]
pub struct WatchQuery {
    #[serde(default)]
    name: String,
    #[serde(default)]
    id: String,
}

/// Text from a client made safe for one line of the log.
fn log_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(200).collect()
}

/// Wraps the upload route. A request refused before the body is read (no
/// rights, bad name, folder gone, broken query) is answered while the browser
/// is still sending the file, and the browser then reports a network error
/// instead of the answer. So the refusal is logged and remembered here.
pub async fn watch_upload(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Response {
    let (name, id) = match Query::<WatchQuery>::try_from_uri(request.uri()) {
        Ok(Query(q)) => (q.name, q.id),
        Err(_) => (String::new(), String::new()),
    };
    let trace = UploadTrace::default();
    request.extensions_mut().insert(trace.clone());
    let response = next.run(request).await;
    if response.status() != StatusCode::OK && !trace.0.load(Ordering::Relaxed) {
        let code = response.extensions().get::<ErrorCode>().map(|c| c.0).unwrap_or("bad_request");
        crate::log_warn!(
            "upload of \"{}\" from {} refused: {} ({})",
            log_text(&name),
            addr.ip(),
            code,
            response.status()
        );
        state.note_upload_failure(&id, code, 0);
    }
    response
}

#[derive(Deserialize)]
pub struct UploadReport {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    size: f64,
    #[serde(default)]
    sent: f64,
    #[serde(default)]
    readable: bool,
    #[serde(default)]
    mtime: f64,
}

/// `POST /api/upload-failed`: the page tells what it saw of a broken upload
/// (written to the log) and learns what the server knows about it.
pub async fn upload_failed(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    user: Principal,
    headers: HeaderMap,
    Json(report): Json<UploadReport>,
) -> Json<Value> {
    let known = state.upload_failure(&report.id);
    let server_side = match known {
        Some((code, received)) => format!("{code}, {received} bytes received"),
        None => "this upload never reached the server".to_string(),
    };
    let browser = headers.get(USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("");
    crate::log_warn!(
        "page report by {} from {}: upload of \"{}\" broke at {} of {} bytes, file still readable: {}, file time: {}; server side: {}; browser: {}",
        user.actor(),
        addr.ip(),
        log_text(&report.name),
        report.sent as u64,
        report.size as u64,
        if report.readable { "yes" } else { "no" },
        report.mtime as i64,
        server_side,
        log_text(browser)
    );
    Json(json!({
        "known": known.is_some(),
        "error": known.map(|k| k.0),
        "received": known.map(|k| k.1),
    }))
}

/// `PUT /api/upload?dir=..&name=..` with the raw file as the body.
/// The body is written to disk as it arrives; nothing is buffered in memory
/// beyond a 1 MiB write buffer, so the size of the file does not matter.
pub async fn upload(
    State(state): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Extension(trace): Extension<UploadTrace>,
    user: Principal,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<Json<Value>> {
    user.require(P_UPLOAD)?;
    let target = UploadTarget {
        dir: crate::access::resolve(&state, &user, &clean_rel(&query.dir)?)?,
        name: query.name,
        mtime: query.mtime,
        id: query.id,
        actor: user.actor().to_string(),
        via: None,
        hash: false,
    };
    let done = receive_upload(&state, addr.ip(), trace, target, &headers, body).await?;
    Ok(Json(json!({ "name": done.name, "label": done.label, "size": done.size })))
}

/// Where an upload goes and on whose behalf.
pub struct UploadTarget {
    pub dir: String,
    pub name: String,
    pub mtime: Option<String>,
    /// Made up by the page, to ask later why the upload failed.
    pub id: Option<String>,
    /// Who is written as the uploader.
    pub actor: String,
    /// Program that uploads for that person, if any.
    pub via: Option<String>,
    /// Compute the SHA-256 of the received bytes.
    pub hash: bool,
}

pub struct Uploaded {
    /// Name on disk.
    pub name: String,
    /// Name people see, when it differs from the name on disk.
    pub label: Option<String>,
    pub rel: String,
    pub size: u64,
    pub sha256: Option<String>,
}

/// Writes a request body into the storage folder as it arrives. Rights are
/// checked by the caller.
pub async fn receive_upload(
    state: &Shared,
    from: IpAddr,
    trace: UploadTrace,
    query: UploadTarget,
    headers: &HeaderMap,
    body: Body,
) -> ApiResult<Uploaded> {
    let dir_rel = clean_rel(&query.dir)?;
    if !valid_name(&query.name) {
        return Err(ApiError::bad("bad_name"));
    }
    let root = state.root()?;
    let dir = abs(&root, &dir_rel);
    match tokio::fs::metadata(&dir).await {
        Ok(md) if md.is_dir() => {}
        _ => return Err(ApiError::not_found()),
    }

    let temp = dir.join(format!("{TEMP_PREFIX}{}.part", to_hex(&random_bytes(8))));
    // Declared before the file so it is dropped after the file is closed.
    let mut guard = TempGuard(Some(temp.clone()));
    let file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .await?;
    let mut writer = BufWriter::with_capacity(UPLOAD_BUFFER, file);

    let mut note = UploadNote {
        state: state.clone(),
        trace,
        id: query.id.clone(),
        name: query.name.clone(),
        who: query.actor.clone(),
        from,
        expected: headers
            .get(CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse().ok()),
        received: 0,
        code: "upload_aborted",
        reason: "the browser closed the connection".to_string(),
        finished: false,
    };

    let mut hasher = query.hash.then(Sha256::new);
    let mut stream = body.into_data_stream();
    let mut total: u64 = 0;
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(e) => {
                note.reason = format!("the browser stopped sending ({e})");
                return Err(ApiError::bad("upload_aborted"));
            }
        };
        if let Err(e) = writer.write_all(&chunk).await {
            note.reason = format!("writing to the disk failed ({e})");
            let error = ApiError::from(e);
            note.code = error.code;
            return Err(error);
        }
        if let Some(hasher) = hasher.as_mut() {
            hasher.update(&chunk);
        }
        total += chunk.len() as u64;
        note.received = total;
    }
    if let Err(e) = writer.flush().await {
        note.reason = format!("writing to the disk failed ({e})");
        let error = ApiError::from(e);
        note.code = error.code;
        return Err(error);
    }
    if note.expected.is_some_and(|expected| expected != total) {
        note.reason = "the body is shorter than announced".to_string();
        return Err(ApiError::bad("upload_aborted"));
    }
    note.finished = true;
    let file = writer.into_inner().into_std().await;

    // On disk the file gets a Latin name; people see the original one.
    let wanted = crate::access::latin_file_name(&query.name);
    let name = wanted.clone();
    // A missing, negative or otherwise odd time simply leaves "now" on the file.
    let mtime = query.mtime.as_deref().and_then(|v| v.parse::<u64>().ok()).filter(|ms| *ms > 0);
    let temp_for_task = temp.clone();
    let final_name = tokio::task::spawn_blocking(move || -> io::Result<String> {
        if let Some(ms) = mtime {
            let _ = file.set_modified(UNIX_EPOCH + Duration::from_millis(ms));
        }
        drop(file);
        place_unique(&dir, &name, &temp_for_task)
    })
    .await??;
    guard.0 = None;

    let label = shown_name(query.name.trim(), &wanted, &final_name);
    let rel = join_rel(&dir_rel, &final_name);
    {
        let conn = state.db();
        db::set_meta_upload(&conn, &rel, &query.actor, query.via.as_deref(), label.as_deref())?;
        db::add_log_via(&conn, &query.actor, query.via.as_deref().unwrap_or(""), "upload", &rel, &total.to_string());
    }
    Ok(Uploaded {
        name: final_name,
        label,
        rel,
        size: total,
        sha256: hasher.map(|h| to_hex(&h.finalize())),
    })
}

/// The name people see for an uploaded file: the original one, with the
/// same " (1)" the disk name got when it was taken. None when the name on
/// disk already says it.
fn shown_name(original: &str, wanted: &str, placed: &str) -> Option<String> {
    let shown = if placed == wanted {
        original.to_string()
    } else {
        let (wanted_stem, wanted_ext) = split_name(wanted);
        let number = placed
            .strip_prefix(wanted_stem)
            .and_then(|rest| rest.strip_suffix(wanted_ext))
            .unwrap_or("");
        let (stem, ext) = split_name(original);
        format!("{stem}{number}{ext}")
    };
    (shown != placed).then_some(shown)
}

/// Gives the uploaded file its final name. If the name is taken, ` (1)`,
/// ` (2)` and so on are added before the extension.
fn place_unique(dir: &Path, name: &str, temp: &Path) -> io::Result<String> {
    let (stem, ext) = split_name(name);
    for n in 0..100_000u32 {
        let candidate = if n == 0 { name.to_string() } else { format!("{stem} ({n}){ext}") };
        let target = dir.join(&candidate);
        if target.exists() {
            continue;
        }
        // Reserve the name first: creating a new file fails if another
        // upload took the same name a moment ago.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&target) {
            Ok(placeholder) => {
                drop(placeholder);
                if let Err(e) = std::fs::rename(temp, &target) {
                    let _ = std::fs::remove_file(&target);
                    return Err(e);
                }
                return Ok(candidate);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no free file name"))
}

// ---------------------------------------------------------------- download

#[derive(Deserialize)]
pub struct ServeQuery {
    /// Session id of a signed direct link.
    u: Option<i64>,
    /// Signature of a signed direct link.
    k: Option<String>,
    /// Present when the file must be saved instead of shown.
    dl: Option<String>,
}

enum RangeSpec {
    Full,
    Part(u64, u64),
    Unsatisfiable,
}

/// Parses a single `bytes=` range. Anything else is served as a whole file.
fn parse_range(value: &str, size: u64) -> RangeSpec {
    let Some(spec) = value.trim().strip_prefix("bytes=") else { return RangeSpec::Full };
    if spec.contains(',') {
        return RangeSpec::Full;
    }
    let Some((start, end)) = spec.trim().split_once('-') else { return RangeSpec::Full };
    let (start, end) = (start.trim(), end.trim());
    if start.is_empty() {
        // Suffix form: the last N bytes.
        let Ok(count) = end.parse::<u64>() else { return RangeSpec::Full };
        if count == 0 || size == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Part(size.saturating_sub(count), size - 1);
    }
    let Ok(first) = start.parse::<u64>() else { return RangeSpec::Full };
    if first >= size {
        return RangeSpec::Unsatisfiable;
    }
    let last = if end.is_empty() {
        size - 1
    } else {
        match end.parse::<u64>() {
            Ok(v) => v.min(size - 1),
            Err(_) => return RangeSpec::Full,
        }
    };
    if last < first {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Part(first, last)
}

fn header(value: &str) -> HeaderValue {
    HeaderValue::from_str(value).unwrap_or_else(|_| HeaderValue::from_static(""))
}

/// `GET /f/<path>`: the file itself, shown inline or saved (`?dl=1`).
pub async fn serve(
    State(state): State<Shared>,
    UrlPath(path): UrlPath<String>,
    Query(query): Query<ServeQuery>,
    headers: HeaderMap,
) -> Response {
    match serve_inner(&state, &path, &query, &headers, false).await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}

/// The file as an attachment, for a caller whose right to read it has been
/// checked already (a download ticket given to a connected program).
pub async fn serve_trusted(state: &Shared, rel_path: &str, headers: &HeaderMap) -> Response {
    let query = ServeQuery { u: None, k: None, dl: Some(String::new()) };
    match serve_inner(state, rel_path, &query, headers, true).await {
        Ok(response) => response,
        Err(e) => e.into_response(),
    }
}

async fn serve_inner(
    state: &Shared,
    path: &str,
    query: &ServeQuery,
    headers: &HeaderMap,
    trusted: bool,
) -> ApiResult<Response> {
    let rel = clean_rel(path)?;
    if rel.is_empty() {
        return Err(ApiError::not_found());
    }
    // Who asks: a program with a key (checked by the caller), the session
    // named in a signed direct link, or the session cookie.
    let rel = if trusted {
        rel
    } else {
        let viewer = match (query.u, query.k.as_deref()) {
            (Some(session), Some(signature)) if auth::check_link(state, session, &rel, signature) => {
                auth::from_session(state, session)
            }
            _ => auth::from_headers(state, headers),
        };
        let viewer = viewer.ok_or_else(ApiError::auth)?;
        crate::access::resolve(state, &viewer, &rel)?
    };

    let root = state.root()?;
    let mut file = tokio::fs::File::open(abs(&root, &rel)).await?;
    let md = file.metadata().await?;
    if md.is_dir() {
        return Err(ApiError::not_found());
    }
    let size = md.len();
    let name = name_of(&rel);
    let (kind, mime) = types::classify(name);
    let etag = format!("\"{:x}-{:x}\"", size, unix_secs(md.modified()));

    let mut out = HeaderMap::new();
    out.insert(ETAG, header(&etag));
    out.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    out.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    out.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));

    if headers.get(IF_NONE_MATCH).and_then(|v| v.to_str().ok()) == Some(etag.as_str()) {
        return Ok((StatusCode::NOT_MODIFIED, out).into_response());
    }

    // Text and source files are always sent as plain text, so a stored HTML
    // page can never run scripts on this origin.
    let content_type = match kind {
        Kind::Text | Kind::Code => {
            let mut sample = vec![0u8; 64 * 1024];
            let read = read_up_to(&mut file, &mut sample).await?;
            format!("text/plain; charset={}", types::text_charset(&sample[..read]))
        }
        _ => mime.to_string(),
    };
    out.insert(CONTENT_TYPE, header(&content_type));
    if mime == "image/svg+xml" {
        out.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    }
    let disposition = if query.dl.is_some() { "attachment" } else { "inline" };
    // A downloaded file is saved under the name people see.
    let shown = db::get_meta(&state.db(), &rel).ok().flatten().and_then(|m| m.label);
    let save_as = shown.as_deref().unwrap_or(name);
    out.insert(
        CONTENT_DISPOSITION,
        header(&format!("{disposition}; filename*=UTF-8''{}", utf8_percent_encode(save_as, FILENAME_SET))),
    );

    let mut range = match headers.get(RANGE).and_then(|v| v.to_str().ok()) {
        Some(value) => parse_range(value, size),
        None => RangeSpec::Full,
    };
    if let Some(condition) = headers.get(IF_RANGE).and_then(|v| v.to_str().ok()) {
        if condition != etag {
            range = RangeSpec::Full;
        }
    }

    let (status, start, length) = match range {
        RangeSpec::Unsatisfiable => {
            out.insert(CONTENT_RANGE, header(&format!("bytes */{size}")));
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, out).into_response());
        }
        RangeSpec::Part(first, last) => {
            out.insert(CONTENT_RANGE, header(&format!("bytes {first}-{last}/{size}")));
            (StatusCode::PARTIAL_CONTENT, first, last - first + 1)
        }
        RangeSpec::Full => (StatusCode::OK, 0, size),
    };
    out.insert(CONTENT_LENGTH, header(&length.to_string()));

    file.seek(SeekFrom::Start(start)).await?;
    let stream = ReaderStream::with_capacity(file.take(length), DOWNLOAD_CHUNK);
    Ok((status, out, Body::from_stream(stream)).into_response())
}

/// Reads until the buffer is full or the file ends.
pub async fn read_up_to(file: &mut tokio::fs::File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = file.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(valid_name("photo.jpg"));
        assert!(valid_name("Отчёт за май.docx"));
        assert!(valid_name(".gitignore"));
        assert!(!valid_name(".."));
        assert!(!valid_name("a/b"));
        assert!(!valid_name("a\\b"));
        assert!(!valid_name("c:"));
        assert!(!valid_name("con"));
        assert!(!valid_name("NUL.txt"));
        assert!(!valid_name("name."));
        assert!(!valid_name("name "));
        assert!(!valid_name(".~fsup-1234.part"));
    }

    #[test]
    fn rel_paths() {
        assert_eq!(clean_rel("/a//b/").unwrap(), "a/b");
        assert_eq!(clean_rel("").unwrap(), "");
        assert!(clean_rel("a/../b").is_err());
        assert!(clean_rel("a/c:/b").is_err());
        assert!(clean_rel("..\\x").is_err());
    }

    #[test]
    fn ranges() {
        assert!(matches!(parse_range("bytes=0-99", 1000), RangeSpec::Part(0, 99)));
        assert!(matches!(parse_range("bytes=500-", 1000), RangeSpec::Part(500, 999)));
        assert!(matches!(parse_range("bytes=-100", 1000), RangeSpec::Part(900, 999)));
        assert!(matches!(parse_range("bytes=0-5000", 1000), RangeSpec::Part(0, 999)));
        assert!(matches!(parse_range("bytes=1000-", 1000), RangeSpec::Unsatisfiable));
        assert!(matches!(parse_range("bytes=5-2", 1000), RangeSpec::Unsatisfiable));
        assert!(matches!(parse_range("bytes=0-1,5-6", 1000), RangeSpec::Full));
        assert!(matches!(parse_range("items=0-1", 1000), RangeSpec::Full));
    }

    #[test]
    fn split() {
        assert_eq!(split_name("a.tar.gz"), ("a.tar", ".gz"));
        assert_eq!(split_name("noext"), ("noext", ""));
        assert_eq!(split_name(".hidden"), (".hidden", ""));
    }
}
