//! fserver-mailbox: a mailbox between an agent on the internet and a home
//! file server that cannot be reached from outside.
//!
//! The agent leaves letters (commands) and files here with its key. The home
//! server comes by every few seconds with its own key, takes the letters,
//! does the work at home and leaves the answers. The home network opens no
//! port: both sides only make outgoing requests to this service.
//!
//! The protocol is in PROTOCOL.md, which this program also serves at /help.
//! Letters are kept as small JSON files and files as plain files in the data
//! folder, so a restart loses nothing.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::body::{Body, BodyDataStream};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_TYPE, HOST};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const PROTOCOL: &str = include_str!("../PROTOCOL.md");
const PROTOCOL_VERSION: u32 = 1;

const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
const AGENT_KEY_PREFIX: &str = "fma_";
const HOME_KEY_PREFIX: &str = "fmh_";
const MB: u64 = 1024 * 1024;

/// Letters handed to the home server in one visit.
const TAKE_AT_ONCE: usize = 10;
/// Letters that may wait at the same time.
const MAX_WAITING: usize = 1000;
/// Size of a letter body.
const MAX_LETTER_BYTES: usize = 64 * 1024;
const MAX_PATH_CHARS: usize = 1000;
const MAX_NAME_CHARS: usize = 200;
const MAX_TITLE_CHARS: usize = 200;
const MAX_DESCRIPTION_CHARS: usize = 2000;
/// How much of a refused body is read and thrown away, so that the sender
/// gets the answer instead of a broken connection.
const DRAIN_BYTES: u64 = 64 * MB;
/// Longest wait of `GET /v1/letters/<id>?wait=`.
const MAX_WAIT_SECS: u64 = 30;

// ------------------------------------------------------------------ data

#[derive(Serialize, Deserialize, Clone)]
struct Config {
    /// Address to listen on. Keep it local and put a reverse proxy with
    /// HTTPS in front.
    listen: String,
    /// SHA-256 of the two keys. The keys themselves are shown once.
    agent_key_sha256: String,
    home_key_sha256: String,
    /// Largest file, MB.
    max_file_mb: u64,
    /// All files kept at the same time, MB.
    max_total_mb: u64,
    /// How long letters and files are kept, hours.
    keep_hours: u64,
    /// The address the agent and the home server use, for example
    /// "https://example.com/mailbox". Shown in /help. Empty: taken from
    /// the request.
    #[serde(default)]
    public_url: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
enum Status {
    Queued,
    Taken,
    Done,
    Failed,
    Expired,
}

impl Status {
    fn is_final(self) -> bool {
        matches!(self, Status::Done | Status::Failed | Status::Expired)
    }
}

#[derive(Serialize, Deserialize, Clone)]
struct FileInfo {
    name: String,
    size: u64,
    sha256: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Letter {
    id: String,
    command: String,
    args: Map<String, Value>,
    status: Status,
    created: i64,
    taken: Option<i64>,
    answered: Option<i64>,
    answer: Option<Value>,
    error: Option<Value>,
    file: Option<FileInfo>,
}

struct Inner {
    /// Every letter, oldest first.
    letters: Vec<Letter>,
    /// When the home server came by last (Unix seconds), and how often it
    /// says it comes.
    home_seen: i64,
    home_every: u64,
    home_version: String,
}

struct App {
    dir: PathBuf,
    cfg: Config,
    inner: Mutex<Inner>,
    /// Requests of the home server that hang right now, waiting for a letter.
    home_waiting: AtomicUsize,
}

/// Counts one hanging request of the home server for as long as it lives,
/// also when the connection breaks and the request is dropped half-way.
struct Waiting<'a>(&'a AtomicUsize);

impl<'a> Waiting<'a> {
    fn new(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Waiting(counter)
    }
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

type Shared = Arc<App>;

impl App {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn letter_path(&self, id: &str) -> PathBuf {
        self.dir.join("letters").join(format!("{id}.json"))
    }

    fn file_path(&self, id: &str) -> PathBuf {
        self.dir.join("files").join(id)
    }

    fn keep_secs(&self) -> i64 {
        (self.cfg.keep_hours.max(1) * 3600) as i64
    }

    fn max_file_bytes(&self) -> u64 {
        self.cfg.max_file_mb.max(1) * MB
    }

    fn max_total_bytes(&self) -> u64 {
        self.cfg.max_total_mb.max(1) * MB
    }

    /// Bytes of all files kept now, unfinished ones included.
    fn used_bytes(&self) -> u64 {
        std::fs::read_dir(self.dir.join("files"))
            .map(|dir| dir.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
            .unwrap_or(0)
    }

    /// Writes a letter to disk: a temporary file first, then a rename, so a
    /// crash never leaves half a letter.
    fn save(&self, letter: &Letter) {
        let path = self.letter_path(&letter.id);
        let temp = path.with_extension("tmp");
        let done = serde_json::to_vec_pretty(letter)
            .map_err(|e| e.to_string())
            .and_then(|bytes| std::fs::write(&temp, bytes).map_err(|e| e.to_string()))
            .and_then(|_| std::fs::rename(&temp, &path).map_err(|e| e.to_string()));
        if let Err(e) = done {
            log(&format!("ERROR could not save the letter {}: {e}", letter.id));
        }
    }

    fn erase_file(&self, id: &str) {
        let _ = std::fs::remove_file(self.file_path(id));
        let _ = std::fs::remove_file(self.file_path(id).with_extension("part"));
    }

    fn erase_letter(&self, id: &str) {
        self.erase_file(id);
        let _ = std::fs::remove_file(self.letter_path(id));
    }
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Unix seconds as "2026-12-26T16:00:00Z".
fn iso(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (the algorithm of Howard Hinnant).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn log(text: &str) {
    println!("{} {text}", iso(now()));
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn sha256_hex(text: &str) -> String {
    to_hex(&Sha256::digest(text.as_bytes()))
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf).expect("the system random generator is not available");
    to_hex(&buf)
}

// ---------------------------------------------------------------- errors

/// An error answer: `{"error": code, "message": words}`.
struct Fail(StatusCode, &'static str, String);

impl Fail {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Fail(status, code, message.into())
    }
    fn auth() -> Self {
        Fail::new(StatusCode::UNAUTHORIZED, "auth", "The key is missing or wrong. Do not retry with the same key; tell your user.")
    }
    fn bad_letter(message: impl Into<String>) -> Self {
        Fail::new(StatusCode::BAD_REQUEST, "bad_letter", message)
    }
    fn bad_name(message: impl Into<String>) -> Self {
        Fail::new(StatusCode::BAD_REQUEST, "bad_name", message)
    }
    fn not_found(what: &str) -> Self {
        Fail::new(StatusCode::NOT_FOUND, "not_found", format!("There is no such {what} here."))
    }
    fn not_ready(message: impl Into<String>) -> Self {
        Fail::new(StatusCode::CONFLICT, "not_ready", message)
    }
    fn internal(e: impl std::fmt::Display) -> Self {
        log(&format!("ERROR {e}"));
        Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "The mailbox could not do this (internal error).")
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1, "message": self.2 }))).into_response()
    }
}

type Answer = Result<Response, Fail>;

fn ok(value: Value) -> Answer {
    Ok(Json(value).into_response())
}

// ------------------------------------------------------------------ keys

#[derive(PartialEq, Eq, Clone, Copy)]
enum Role {
    Agent,
    Home,
}

/// Compares two strings without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn role(app: &App, headers: &HeaderMap) -> Option<Role> {
    let key = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
        .map(str::trim)
        .filter(|key| !key.is_empty() && key.len() <= 200)?;
    let hash = sha256_hex(key);
    if same(&hash, &app.cfg.agent_key_sha256) {
        Some(Role::Agent)
    } else if same(&hash, &app.cfg.home_key_sha256) {
        Some(Role::Home)
    } else {
        None
    }
}

/// Lets the request through only with the key of this role. A wrong key
/// costs a short pause, so keys cannot be tried quickly.
async fn need(app: &App, headers: &HeaderMap, want: Role) -> Result<(), Fail> {
    if role(app, headers) == Some(want) {
        return Ok(());
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    Err(Fail::auth())
}

// ----------------------------------------------------------- strict input

/// A path inside the storage of the home server: forward slashes, no
/// "..", nothing that could be read in two ways.
fn check_path(raw: &str, field: &str, may_be_root: bool) -> Result<String, Fail> {
    let path = raw.trim().trim_end_matches('/');
    let bad = |why: &str| Fail::bad_letter(format!("\"{field}\" {why}. Example: \"Default\" or \"Reports/2026/may.pdf\"."));
    if path.is_empty() {
        return if may_be_root && raw.trim().is_empty() {
            Ok(String::new())
        } else {
            Err(bad("must not be empty"))
        };
    }
    if path.chars().count() > MAX_PATH_CHARS {
        return Err(bad("is too long"));
    }
    if path.starts_with('/') {
        return Err(bad("must not start with a slash: it is relative to the storage of the home server"));
    }
    if path.contains('\\') {
        return Err(bad("must use forward slashes"));
    }
    if path.chars().any(char::is_control) {
        return Err(bad("has control characters"));
    }
    if path.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err(bad("must not have empty parts, \".\" or \"..\""));
    }
    Ok(path.to_string())
}

fn check_name(raw: &str) -> Result<String, Fail> {
    let name = raw.trim();
    let bad = |why: &str| Fail::bad_name(format!("The file name {why}."));
    if name.is_empty() {
        return Err(bad("is missing: add ?name=<file name>"));
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(bad("is longer than 200 characters"));
    }
    if name.chars().any(|c| c.is_control() || "\\/:*?\"<>|".contains(c)) {
        return Err(bad("has characters that are not allowed (\\ / : * ? \" < > |)"));
    }
    if name == "." || name == ".." || name.ends_with('.') {
        return Err(bad("must not be \".\" or \"..\" or end with a dot"));
    }
    Ok(name.to_string())
}

fn check_text(raw: &str, field: &str, max: usize) -> Result<String, Fail> {
    let text: String = raw.chars().filter(|c| !c.is_control() || *c == '\n').collect::<String>().trim().to_string();
    if text.chars().count() > max {
        return Err(Fail::bad_letter(format!("\"{field}\" is longer than {max} characters.")));
    }
    Ok(text)
}

/// Turns the body of `POST /v1/letters` into a command and its fields, or
/// says exactly what is wrong with it.
fn read_letter(body: &[u8]) -> Result<(String, Map<String, Value>), Fail> {
    let value: Value = serde_json::from_slice(body)
        .map_err(|e| Fail::bad_letter(format!("The body is not valid JSON ({e}). Example: {{\"command\": \"list\", \"path\": \"Default\"}}")))?;
    let Value::Object(mut map) = value else {
        return Err(Fail::bad_letter("The body must be a JSON object. Example: {\"command\": \"list\", \"path\": \"Default\"}"));
    };
    let command = match map.remove("command") {
        Some(Value::String(command)) => command,
        Some(_) => return Err(Fail::bad_letter("\"command\" must be a string.")),
        None => return Err(Fail::bad_letter("\"command\" is missing. Commands: ping, list, get, mkdir, describe.")),
    };
    let allowed: &[&str] = match command.as_str() {
        "ping" => &[],
        "list" | "get" | "mkdir" => &["path"],
        "describe" => &["path", "title", "description"],
        "put" => {
            return Err(Fail::bad_letter(
                "A file is sent with PUT /v1/files?name=<file name>&folder=<folder>, with the file as the body, not with a letter.",
            ))
        }
        _ => {
            return Err(Fail::new(
                StatusCode::BAD_REQUEST,
                "unknown_command",
                format!("There is no command \"{command}\". Commands: ping, list, get, mkdir, describe. There is no command to delete, rename or move."),
            ))
        }
    };
    let mut text = Map::new();
    for (key, value) in &map {
        if !allowed.contains(&key.as_str()) {
            let fields = if allowed.is_empty() { "none".to_string() } else { allowed.join(", ") };
            return Err(Fail::bad_letter(format!("Unknown field \"{key}\" for the command \"{command}\". Its fields: {fields}.")));
        }
        let Value::String(s) = value else {
            return Err(Fail::bad_letter(format!("\"{key}\" must be a string.")));
        };
        text.insert(key.clone(), Value::String(s.clone()));
    }
    let field = |name: &str| text.get(name).and_then(Value::as_str);
    let mut args = Map::new();
    match command.as_str() {
        "ping" => {}
        "list" => {
            args.insert("path".into(), Value::String(check_path(field("path").unwrap_or(""), "path", true)?));
        }
        _ => {
            let Some(path) = field("path") else {
                return Err(Fail::bad_letter(format!("\"path\" is missing: the command \"{command}\" needs it.")));
            };
            args.insert("path".into(), Value::String(check_path(path, "path", false)?));
        }
    }
    if command == "describe" {
        if field("title").is_none() && field("description").is_none() {
            return Err(Fail::bad_letter("The command \"describe\" needs \"title\" or \"description\" (or both)."));
        }
        if let Some(title) = field("title") {
            args.insert("title".into(), Value::String(check_text(title, "title", MAX_TITLE_CHARS)?));
        }
        if let Some(description) = field("description") {
            args.insert("description".into(), Value::String(check_text(description, "description", MAX_DESCRIPTION_CHARS)?));
        }
    }
    Ok((command, args))
}

// --------------------------------------------------------------- answers

/// A letter as the agent sees it.
fn shown(app: &App, letter: &Letter) -> Value {
    let mut out = json!({
        "id": letter.id,
        "command": letter.command,
        "args": letter.args,
        "status": letter.status,
        "created": iso(letter.created),
    });
    let map = out.as_object_mut().expect("an object");
    if let Some(taken) = letter.taken {
        map.insert("taken".into(), json!(iso(taken)));
    }
    if let Some(answered) = letter.answered {
        map.insert("answered".into(), json!(iso(answered)));
    }
    if let Some(answer) = &letter.answer {
        map.insert("answer".into(), answer.clone());
    }
    if let Some(error) = &letter.error {
        map.insert("error".into(), error.clone());
    }
    if let Some(file) = &letter.file {
        map.insert("file".into(), json!(file));
        if letter.command == "get" && letter.status == Status::Done && app.file_path(&letter.id).is_file() {
            map.insert("download".into(), json!(format!("/v1/letters/{}/file", letter.id)));
        }
    }
    out
}

fn waiting(inner: &Inner) -> usize {
    inner.letters.iter().filter(|l| !l.status.is_final()).count()
}

/// Puts a new letter into the queue.
fn enqueue(app: &App, id: String, command: &str, args: Map<String, Value>, file: Option<FileInfo>) -> Letter {
    let letter = Letter {
        id,
        command: command.to_string(),
        args,
        status: Status::Queued,
        created: now(),
        taken: None,
        answered: None,
        answer: None,
        error: None,
        file,
    };
    app.save(&letter);
    app.inner().letters.push(letter.clone());
    letter
}

fn valid_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn find(app: &App, id: &str) -> Result<Letter, Fail> {
    if !valid_id(id) {
        return Err(Fail::not_found("letter"));
    }
    app.inner().letters.iter().find(|l| l.id == id).cloned().ok_or_else(|| Fail::not_found("letter"))
}

// ----------------------------------------------------------------- files

/// Receives a file body into the data folder as the file of this letter.
/// Returns its size and SHA-256.
async fn receive(app: &App, id: &str, headers: &HeaderMap, stream: &mut BodyDataStream) -> Result<(u64, String), Fail> {
    let max_file = app.max_file_bytes();
    let max_total = app.max_total_bytes();
    let too_big = || {
        Fail::new(StatusCode::PAYLOAD_TOO_LARGE, "too_big", format!("The file is larger than the mailbox accepts ({} MB).", max_file / MB))
    };
    let no_space = || Fail::new(StatusCode::INSUFFICIENT_STORAGE, "no_space", "The mailbox is full. Delete old letters or wait until they expire.");
    let announced = headers.get(CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if announced.is_some_and(|n| n > max_file) {
        return Err(too_big());
    }
    let used = app.used_bytes();
    if used + announced.unwrap_or(0) > max_total {
        return Err(no_space());
    }
    let target = app.file_path(id);
    let part = target.with_extension("part");
    let mut file = tokio::fs::File::create(&part).await.map_err(Fail::internal)?;
    let mut hasher = Sha256::new();
    let mut size = 0u64;
    let result: Result<(), Fail> = async {
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| Fail::new(StatusCode::BAD_REQUEST, "upload_aborted", "The body broke off before the whole file arrived. Send it again."))?;
            size += chunk.len() as u64;
            if size > max_file {
                return Err(too_big());
            }
            if used + size > max_total {
                return Err(no_space());
            }
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(Fail::internal)?;
        }
        if announced.is_some_and(|n| n != size) {
            return Err(Fail::new(StatusCode::BAD_REQUEST, "upload_aborted", "The body ended before the announced length. Send the file again."));
        }
        file.flush().await.map_err(Fail::internal)?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(e);
    }
    tokio::fs::rename(&part, &target).await.map_err(Fail::internal)?;
    Ok((size, to_hex(&hasher.finalize())))
}

/// Reads and throws away the rest of a body that was refused. Many clients
/// send the whole body before they read the answer; if the connection is
/// closed under them they see a network failure, not the reason. Bounded in
/// size and time: beyond that the connection is simply closed.
async fn drain(stream: &mut BodyDataStream) {
    let rest = async {
        let mut left = DRAIN_BYTES;
        while let Some(Ok(chunk)) = stream.next().await {
            left = left.saturating_sub(chunk.len() as u64);
            if left == 0 {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(30), rest).await;
}

/// Percent-encodes a file name for the `filename*` of a download.
fn encode(name: &str) -> String {
    name.bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect()
}

async fn send_file(app: &App, letter: &Letter) -> Answer {
    let file = tokio::fs::File::open(app.file_path(&letter.id)).await.map_err(|_| Fail::not_found("file"))?;
    let size = file.metadata().await.map_err(Fail::internal)?.len();
    let name = letter.file.as_ref().map(|f| f.name.as_str()).unwrap_or("file");
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(CONTENT_LENGTH, HeaderValue::from(size));
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename*=UTF-8''{}", encode(name))) {
        headers.insert(CONTENT_DISPOSITION, value);
    }
    Ok((headers, Body::from_stream(ReaderStream::with_capacity(file, 64 * 1024))).into_response())
}

// ----------------------------------------------------- requests: anybody

/// `GET /help`: the whole protocol as text. Nothing secret is in it.
async fn help(State(app): State<Shared>, headers: HeaderMap) -> Response {
    let host = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.is_empty() && h.len() <= 100 && h.bytes().all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b)))
        .unwrap_or("mailbox.example.com");
    let local = host.starts_with("127.") || host.starts_with("localhost") || host.starts_with("[::1]");
    let public = app.cfg.public_url.trim().trim_end_matches('/');
    let base = if public.is_empty() { format!("{}://{host}", if local { "http" } else { "https" }) } else { public.to_string() };
    let text = PROTOCOL.replace("{base}", &base).replace("{keep_hours}", &app.cfg.keep_hours.max(1).to_string());
    ([(CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"))], text).into_response()
}

async fn no_such_address() -> Fail {
    Fail::new(StatusCode::NOT_FOUND, "not_found", "There is no such address. GET /help has the whole protocol.")
}

// --------------------------------------------------- requests: the agent

/// `GET /v1/status`
async fn status(State(app): State<Shared>, headers: HeaderMap) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let used = app.used_bytes();
    let waiting = app.home_waiting.load(Ordering::Relaxed) > 0;
    let inner = app.inner();
    let quiet = now() - inner.home_seen;
    // The home server counts as present while one of its requests hangs
    // here, or while it keeps its own pace, with room for a slow request.
    let online = waiting || (inner.home_seen > 0 && quiet <= (inner.home_every * 3).max(30) as i64);
    ok(json!({
        "service": "fserver-mailbox",
        "version": VERSION,
        "protocol": PROTOCOL_VERSION,
        "time": iso(now()),
        "home_online": online,
        "home_instant": waiting,
        "home_last_seen": (inner.home_seen > 0).then(|| iso(inner.home_seen)),
        "home_comes_every_seconds": (inner.home_seen > 0).then_some(inner.home_every),
        "home_version": (!inner.home_version.is_empty()).then(|| inner.home_version.clone()),
        "letters_queued": inner.letters.iter().filter(|l| l.status == Status::Queued).count(),
        "letters_taken": inner.letters.iter().filter(|l| l.status == Status::Taken).count(),
        "max_file_bytes": app.max_file_bytes(),
        "free_bytes": app.max_total_bytes().saturating_sub(used),
        "keep_hours": app.cfg.keep_hours.max(1),
    }))
}

/// `POST /v1/letters`
async fn letter_post(State(app): State<Shared>, headers: HeaderMap, body: Body) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let bytes = axum::body::to_bytes(body, MAX_LETTER_BYTES)
        .await
        .map_err(|_| Fail::bad_letter("The letter is too large or broke off. A letter is a small JSON object."))?;
    let (command, args) = read_letter(&bytes)?;
    if waiting(&app.inner()) >= MAX_WAITING {
        return Err(Fail::new(StatusCode::TOO_MANY_REQUESTS, "too_many", "Too many letters wait already. Wait for answers or delete letters."));
    }
    let letter = enqueue(&app, random_hex(8), &command, args, None);
    ok(shown(&app, &letter))
}

#[derive(Deserialize)]
struct FileQuery {
    #[serde(default)]
    name: String,
    folder: Option<String>,
    title: Option<String>,
    description: Option<String>,
}

/// `PUT /v1/files?name=..&folder=..`: a file for the home server.
async fn file_put(State(app): State<Shared>, headers: HeaderMap, Query(query): Query<FileQuery>, body: Body) -> Answer {
    let mut stream = body.into_data_stream();
    let result = file_put_checked(&app, &headers, query, &mut stream).await;
    if result.is_err() {
        drain(&mut stream).await;
    }
    result
}

async fn file_put_checked(app: &App, headers: &HeaderMap, query: FileQuery, stream: &mut BodyDataStream) -> Answer {
    need(app, headers, Role::Agent).await?;
    let name = check_name(&query.name)?;
    let mut args = Map::new();
    args.insert("folder".into(), json!(check_path(query.folder.as_deref().unwrap_or("Default"), "folder", false)?));
    args.insert("name".into(), json!(name));
    if let Some(title) = query.title.as_deref().filter(|t| !t.trim().is_empty()) {
        args.insert("title".into(), json!(check_text(title, "title", MAX_TITLE_CHARS)?));
    }
    if let Some(description) = query.description.as_deref().filter(|d| !d.trim().is_empty()) {
        args.insert("description".into(), json!(check_text(description, "description", MAX_DESCRIPTION_CHARS)?));
    }
    if waiting(&app.inner()) >= MAX_WAITING {
        return Err(Fail::new(StatusCode::TOO_MANY_REQUESTS, "too_many", "Too many letters wait already. Wait for answers or delete letters."));
    }
    let id = random_hex(8);
    let (size, sha256) = receive(app, &id, headers, stream).await?;
    let letter = enqueue(app, id, "put", args, Some(FileInfo { name, size, sha256 }));
    ok(shown(app, &letter))
}

#[derive(Deserialize)]
struct ListQuery {
    limit: Option<usize>,
}

/// `GET /v1/letters?limit=20`
async fn letters_list(State(app): State<Shared>, headers: HeaderMap, Query(query): Query<ListQuery>) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let limit = query.limit.unwrap_or(20).clamp(1, 100);
    let letters: Vec<Letter> = app.inner().letters.iter().rev().take(limit).cloned().collect();
    let list: Vec<Value> = letters.iter().map(|l| shown(&app, l)).collect();
    ok(json!({ "count": list.len(), "letters": list }))
}

#[derive(Deserialize)]
struct WaitQuery {
    wait: Option<u64>,
}

/// `GET /v1/letters/<id>?wait=25`
async fn letter_get(
    State(app): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<WaitQuery>,
) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let until = tokio::time::Instant::now() + Duration::from_secs(query.wait.unwrap_or(0).min(MAX_WAIT_SECS));
    loop {
        let letter = find(&app, &id)?;
        if letter.status.is_final() || tokio::time::Instant::now() >= until {
            return ok(shown(&app, &letter));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// `GET /v1/letters/<id>/file`: the file the home server sent for a `get`.
async fn letter_file(State(app): State<Shared>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let letter = find(&app, &id)?;
    if letter.command != "get" {
        return Err(Fail::not_found("file: only a \"get\" letter has a file to fetch"));
    }
    if letter.status != Status::Done {
        return Err(Fail::not_ready(format!("The file is not here yet: the letter is \"{:?}\".", letter.status).to_lowercase()));
    }
    send_file(&app, &letter).await
}

/// `DELETE /v1/letters/<id>`
async fn letter_delete(State(app): State<Shared>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Answer {
    need(&app, &headers, Role::Agent).await?;
    let letter = find(&app, &id)?;
    if letter.status == Status::Taken {
        return Err(Fail::not_ready("The home server is working on this letter. Wait until it is done or failed."));
    }
    app.inner().letters.retain(|l| l.id != id);
    app.erase_letter(&id);
    ok(json!({ "deleted": true, "id": id }))
}

// --------------------------------------------- requests: the home server

#[derive(Deserialize, Default)]
struct Hello {
    #[serde(default)]
    version: String,
    every: Option<u64>,
}

fn seen(inner: &mut Inner, every: Option<u64>) {
    inner.home_seen = now();
    if let Some(every) = every {
        inner.home_every = every.clamp(1, 3600);
    }
}

/// `POST /v1/home/hello`: the home server is (again) at work. Whatever it
/// had taken and not answered goes back to the queue.
async fn home_hello(State(app): State<Shared>, headers: HeaderMap, body: Body) -> Answer {
    need(&app, &headers, Role::Home).await?;
    let bytes = axum::body::to_bytes(body, MAX_LETTER_BYTES).await.unwrap_or_default();
    let hello: Hello = serde_json::from_slice(&bytes).unwrap_or_default();
    let mut back = Vec::new();
    {
        let mut inner = app.inner();
        seen(&mut inner, hello.every);
        inner.home_version = hello.version.chars().filter(|c| !c.is_control()).take(40).collect();
        for letter in inner.letters.iter_mut().filter(|l| l.status == Status::Taken) {
            letter.status = Status::Queued;
            letter.taken = None;
            if letter.command == "get" {
                letter.file = None;
            }
            back.push(letter.clone());
        }
    }
    for letter in &back {
        if letter.command == "get" {
            app.erase_file(&letter.id);
        }
        app.save(letter);
    }
    if !back.is_empty() {
        log(&format!("the home server is back: {} letters returned to the queue", back.len()));
    }
    ok(json!({
        "ok": true,
        "protocol": PROTOCOL_VERSION,
        "version": VERSION,
        "max_file_bytes": app.max_file_bytes(),
        "wait_max": MAX_WAIT_SECS,
    }))
}

#[derive(Deserialize)]
struct NextQuery {
    every: Option<u64>,
    /// Seconds the request may hang until a letter comes.
    wait: Option<u64>,
}

/// `GET /v1/home/next`: hands over the waiting letters, oldest first.
/// With `wait` the request hangs until there is a letter, so a home server
/// with a steady connection gets it at once instead of at its next visit.
async fn home_next(State(app): State<Shared>, headers: HeaderMap, Query(query): Query<NextQuery>) -> Answer {
    need(&app, &headers, Role::Home).await?;
    let wait = query.wait.unwrap_or(0).min(MAX_WAIT_SECS);
    if wait > 0 {
        let _hanging = Waiting::new(&app.home_waiting);
        let until = tokio::time::Instant::now() + Duration::from_secs(wait);
        seen(&mut app.inner(), query.every);
        loop {
            let has_letter = app.inner().letters.iter().any(|l| l.status == Status::Queued);
            if has_letter || tokio::time::Instant::now() >= until {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
    let mut taken = Vec::new();
    {
        let mut inner = app.inner();
        seen(&mut inner, query.every);
        let at = now();
        for letter in inner.letters.iter_mut().filter(|l| l.status == Status::Queued).take(TAKE_AT_ONCE) {
            letter.status = Status::Taken;
            letter.taken = Some(at);
            taken.push(letter.clone());
        }
    }
    for letter in &taken {
        app.save(letter);
    }
    let list: Vec<Value> = taken
        .iter()
        .map(|l| json!({ "id": l.id, "command": l.command, "args": l.args, "file": l.file }))
        .collect();
    ok(json!({ "letters": list }))
}

fn taken_letter(app: &App, id: &str, command: Option<&str>) -> Result<Letter, Fail> {
    let letter = find(app, id)?;
    if letter.status != Status::Taken {
        return Err(Fail::not_ready("This letter is not taken: take it with GET /v1/home/next first."));
    }
    if command.is_some_and(|c| c != letter.command) {
        return Err(Fail::not_found("file for this kind of letter"));
    }
    Ok(letter)
}

/// `GET /v1/home/letters/<id>/file`: the file of a `put` letter.
async fn home_file_get(State(app): State<Shared>, headers: HeaderMap, UrlPath(id): UrlPath<String>) -> Answer {
    need(&app, &headers, Role::Home).await?;
    let letter = taken_letter(&app, &id, Some("put"))?;
    send_file(&app, &letter).await
}

#[derive(Deserialize)]
struct NameQuery {
    name: Option<String>,
}

/// `PUT /v1/home/letters/<id>/file`: the file for a `get` letter.
async fn home_file_put(
    State(app): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    Query(query): Query<NameQuery>,
    body: Body,
) -> Answer {
    let mut stream = body.into_data_stream();
    let result = home_file_put_checked(&app, &headers, &id, query, &mut stream).await;
    if result.is_err() {
        drain(&mut stream).await;
    }
    result
}

async fn home_file_put_checked(app: &App, headers: &HeaderMap, id: &str, query: NameQuery, stream: &mut BodyDataStream) -> Answer {
    need(app, headers, Role::Home).await?;
    let letter = taken_letter(app, id, Some("get"))?;
    let from_path = letter.args.get("path").and_then(Value::as_str).and_then(|p| p.rsplit('/').next()).unwrap_or("file");
    let name = query.name.as_deref().and_then(|n| check_name(n).ok()).unwrap_or_else(|| from_path.to_string());
    let (size, sha256) = receive(app, id, headers, stream).await?;
    let info = FileInfo { name, size, sha256: sha256.clone() };
    let saved = {
        let mut inner = app.inner();
        inner.letters.iter_mut().find(|l| l.id == id).map(|l| {
            l.file = Some(info);
            l.clone()
        })
    };
    match saved {
        Some(letter) => app.save(&letter),
        // The letter was removed meanwhile: the file has no owner.
        None => app.erase_file(id),
    }
    ok(json!({ "size": size, "sha256": sha256 }))
}

#[derive(Deserialize)]
struct Verdict {
    ok: bool,
    answer: Option<Value>,
    error: Option<Value>,
}

/// `POST /v1/home/letters/<id>/answer`: closes a letter.
async fn home_answer(State(app): State<Shared>, headers: HeaderMap, UrlPath(id): UrlPath<String>, body: Body) -> Answer {
    need(&app, &headers, Role::Home).await?;
    taken_letter(&app, &id, None)?;
    let bytes = axum::body::to_bytes(body, 4 * 1024 * 1024).await.map_err(|_| Fail::bad_letter("The answer is too large or broke off."))?;
    let verdict: Verdict = serde_json::from_slice(&bytes).map_err(|e| Fail::bad_letter(format!("The answer is not valid JSON ({e}).")))?;
    let closed = {
        let mut inner = app.inner();
        seen(&mut inner, None);
        inner.letters.iter_mut().find(|l| l.id == id && l.status == Status::Taken).map(|letter| {
            letter.answered = Some(now());
            if verdict.ok {
                letter.status = Status::Done;
                letter.answer = Some(verdict.answer.unwrap_or_else(|| json!({})));
            } else {
                letter.status = Status::Failed;
                letter.error = Some(verdict.error.filter(Value::is_object).unwrap_or_else(|| {
                    json!({ "code": "internal", "message": "The home server could not do this and gave no reason." })
                }));
            }
            letter.clone()
        })
    };
    let Some(letter) = closed else {
        return Err(Fail::not_ready("This letter is not taken any more."));
    };
    // A file for the home server has done its job once the letter is
    // closed; a file from the home server is kept only if the work went well.
    if letter.command == "put" || letter.status == Status::Failed {
        app.erase_file(&id);
    }
    app.save(&letter);
    log(&format!("letter {id} ({}) {}", letter.command, if letter.status == Status::Done { "done" } else { "failed" }));
    ok(json!({ "ok": true }))
}

// ------------------------------------------------------------- upkeep

/// Drops what is too old: letters nobody took, and finished letters with
/// their files.
fn clean_up(app: &App) {
    let limit = now() - app.keep_secs();
    let mut expired = Vec::new();
    let mut gone = Vec::new();
    {
        let mut inner = app.inner();
        for letter in inner.letters.iter_mut() {
            if letter.status == Status::Queued && letter.created < limit {
                letter.status = Status::Expired;
                letter.answered = Some(now());
                expired.push(letter.clone());
            }
        }
        inner.letters.retain(|letter| {
            let old = letter.status.is_final() && letter.answered.unwrap_or(letter.created) < limit && !expired.iter().any(|e| e.id == letter.id);
            if old {
                gone.push(letter.id.clone());
            }
            !old
        });
    }
    for letter in &expired {
        app.erase_file(&letter.id);
        app.save(letter);
    }
    for id in &gone {
        app.erase_letter(id);
    }
    if !expired.is_empty() || !gone.is_empty() {
        log(&format!("clean-up: {} letters expired, {} old letters removed", expired.len(), gone.len()));
    }
}

/// Reads the letters kept on disk and removes what a crash left behind.
fn load_letters(dir: &Path) -> Vec<Letter> {
    let mut letters: Vec<Letter> = std::fs::read_dir(dir.join("letters"))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                .filter_map(|e| std::fs::read(e.path()).ok())
                .filter_map(|bytes| serde_json::from_slice::<Letter>(&bytes).ok())
                .filter(|l| valid_id(&l.id))
                .collect()
        })
        .unwrap_or_default();
    letters.sort_by_key(|l| l.created);
    if let Ok(files) = std::fs::read_dir(dir.join("files")) {
        for entry in files.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let id = name.trim_end_matches(".part");
            if name.ends_with(".part") || !letters.iter().any(|l| l.id == id) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    letters
}

// ------------------------------------------------------------ the program

const USAGE: &str = "\
fserver-mailbox: a mailbox between an agent and a home file server

  fserver-mailbox init [--dir DIR] [--listen ADDR] [--public-url URL]
                                                     create the data folder and the two keys (shown once)
  fserver-mailbox run [--dir DIR]                    run the service
  fserver-mailbox new-key agent|home [--dir DIR]     replace one key (the old one stops working after a restart)
  fserver-mailbox help

DIR defaults to the environment variable MAILBOX_DIR, else ./mailbox-data.
ADDR defaults to 127.0.0.1:8787: put a reverse proxy with HTTPS in front.
URL is the address the agent and the home server will use (for /help), for example https://example.com/mailbox.";

fn option(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|at| args.get(at + 1)).cloned()
}

fn data_dir(args: &[String]) -> PathBuf {
    option(args, "--dir")
        .or_else(|| std::env::var("MAILBOX_DIR").ok().filter(|d| !d.is_empty()))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("mailbox-data"))
}

fn read_config(dir: &Path) -> Result<Config, String> {
    let path = dir.join("config.json");
    let bytes = std::fs::read(&path).map_err(|e| format!("cannot read {}: {e}. Run \"fserver-mailbox init\" first.", path.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("{} is not valid: {e}", path.display()))
}

fn write_config(dir: &Path, cfg: &Config) -> Result<(), String> {
    let path = dir.join("config.json");
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, text + "\n").map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    // The file holds only hashes of the keys, but there is no reason for
    // other accounts of the server to read it.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn new_key(prefix: &str) -> String {
    format!("{prefix}{}", random_hex(32))
}

fn init(args: &[String]) -> Result<(), String> {
    let dir = data_dir(args);
    if dir.join("config.json").exists() {
        return Err(format!("{} is already set up. To replace a key: fserver-mailbox new-key agent|home", dir.display()));
    }
    for sub in ["letters", "files"] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| format!("cannot create {}: {e}", dir.join(sub).display()))?;
    }
    let agent = new_key(AGENT_KEY_PREFIX);
    let home = new_key(HOME_KEY_PREFIX);
    let cfg = Config {
        listen: option(args, "--listen").unwrap_or_else(|| DEFAULT_LISTEN.to_string()),
        agent_key_sha256: sha256_hex(&agent),
        home_key_sha256: sha256_hex(&home),
        max_file_mb: 2048,
        max_total_mb: 10240,
        keep_hours: 24,
        public_url: option(args, "--public-url").unwrap_or_default(),
    };
    write_config(&dir, &cfg)?;
    println!("The mailbox is set up in {}", dir.display());
    println!();
    println!("Two keys were made. They are shown now and never again (only their hashes are kept):");
    println!();
    println!("  key for the agent:        {agent}");
    println!("  key for the home server:  {home}");
    println!();
    println!("Give the first one to the agent together with the address of this service (it reads /help there).");
    println!("Enter the second one on the settings page of the home file server, section \"Mailbox\".");
    println!("Then start the service: fserver-mailbox run --dir {}", dir.display());
    Ok(())
}

fn replace_key(args: &[String]) -> Result<(), String> {
    let dir = data_dir(args);
    let mut cfg = read_config(&dir)?;
    let key = match args.first().map(String::as_str) {
        Some("agent") => {
            let key = new_key(AGENT_KEY_PREFIX);
            cfg.agent_key_sha256 = sha256_hex(&key);
            key
        }
        Some("home") => {
            let key = new_key(HOME_KEY_PREFIX);
            cfg.home_key_sha256 = sha256_hex(&key);
            key
        }
        _ => return Err("say which key: fserver-mailbox new-key agent|home".to_string()),
    };
    write_config(&dir, &cfg)?;
    println!("New key (shown once): {key}");
    println!("Restart the service; the old key stops working then.");
    Ok(())
}

async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run(args: &[String]) -> Result<(), String> {
    let dir = data_dir(args);
    let cfg = read_config(&dir)?;
    for sub in ["letters", "files"] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| format!("cannot create {}: {e}", dir.join(sub).display()))?;
    }
    let letters = load_letters(&dir);
    let address: SocketAddr = cfg.listen.parse().map_err(|e| format!("\"listen\" in config.json is not an address ({e}): {}", cfg.listen))?;
    log(&format!("fserver-mailbox {VERSION} starting, data in {}, {} letters kept", dir.display(), letters.len()));
    let app: Shared = Arc::new(App {
        dir,
        cfg,
        inner: Mutex::new(Inner { letters, home_seen: 0, home_every: 10, home_version: String::new() }),
        home_waiting: AtomicUsize::new(0),
    });

    let router = Router::new()
        .route("/", get(help))
        .route("/help", get(help))
        .route("/v1/status", get(status))
        .route("/v1/letters", get(letters_list).post(letter_post))
        .route("/v1/letters/{id}", get(letter_get).delete(letter_delete))
        .route("/v1/letters/{id}/file", get(letter_file))
        .route("/v1/files", put(file_put))
        .route("/v1/home/hello", post(home_hello))
        .route("/v1/home/next", get(home_next))
        .route("/v1/home/letters/{id}/file", get(home_file_get).put(home_file_put))
        .route("/v1/home/letters/{id}/answer", post(home_answer))
        .fallback(no_such_address)
        .with_state(app.clone());

    let cleaner = app.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            clean_up(&cleaner);
        }
    });

    let listener = tokio::net::TcpListener::bind(address).await.map_err(|e| format!("cannot listen on {address}: {e}"))?;
    log(&format!("listening on {address}"));
    axum::serve(listener, router).with_graceful_shutdown(stop_signal()).await.map_err(|e| e.to_string())?;
    log("stopped");
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    let result = match args.first().map(String::as_str) {
        Some("init") => init(rest),
        Some("new-key") => replace_key(rest),
        Some("run") => tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|runtime| runtime.block_on(run(rest))),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("fserver-mailbox: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_798_300_800), "2026-12-26T16:00:00Z");
        assert_eq!(iso(951_782_400), "2000-02-29T00:00:00Z");
    }

    fn letter(body: &str) -> Result<(String, Map<String, Value>), (&'static str, String)> {
        read_letter(body.as_bytes()).map_err(|f| (f.1, f.2))
    }

    #[test]
    fn letters_are_read_strictly() {
        assert_eq!(letter(r#"{"command":"ping"}"#).unwrap().0, "ping");
        let (command, args) = letter(r#"{"command":"list"}"#).unwrap();
        assert_eq!((command.as_str(), args["path"].as_str()), ("list", Some("")));
        assert_eq!(letter(r#"{"command":"list","path":"Default/"}"#).unwrap().1["path"], "Default");
        assert_eq!(letter(r#"{"command":"get","path":"A/b.txt"}"#).unwrap().1["path"], "A/b.txt");
        assert_eq!(letter(r#"{"command":"describe","path":"A","title":" T "}"#).unwrap().1["title"], "T");

        assert_eq!(letter("not json").unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"["list"]"#).unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"{"path":"A"}"#).unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"{"command":"delete","path":"A"}"#).unwrap_err().0, "unknown_command");
        assert_eq!(letter(r#"{"command":"put","path":"A"}"#).unwrap_err().0, "bad_letter");
        // Nothing is ignored: an extra or misspelled field is an error.
        assert!(letter(r#"{"command":"list","path":"A","recursive":"yes"}"#).unwrap_err().1.contains("recursive"));
        assert!(letter(r#"{"command":"ping","path":"A"}"#).unwrap_err().1.contains("none"));
        assert_eq!(letter(r#"{"command":"list","path":5}"#).unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"{"command":"get"}"#).unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"{"command":"get","path":""}"#).unwrap_err().0, "bad_letter");
        assert_eq!(letter(r#"{"command":"describe","path":"A"}"#).unwrap_err().0, "bad_letter");
        for path in ["../x", "a/../b", "/abs", "a\\b", "a//b", "./a"] {
            let body = json!({ "command": "get", "path": path }).to_string();
            assert_eq!(letter(&body).unwrap_err().0, "bad_letter", "{path}");
        }
    }

    #[test]
    fn file_names() {
        assert_eq!(check_name(" report.pdf ").map_err(|f| f.1), Ok("report.pdf".to_string()));
        assert!(check_name("Отчёт за май.docx").is_ok());
        for name in ["", "a/b", "a\\b", "a:b", "..", "x.", "a?b"] {
            assert!(check_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn keys_are_compared_whole() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
    }
}
