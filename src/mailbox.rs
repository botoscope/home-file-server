//! The mailbox: how an agent on the internet reaches this server without
//! any port being opened at home.
//!
//! A small service (`mailbox/` in this repository) runs on a server the
//! owner trusts. The agent leaves letters and files there. This module comes
//! by every few seconds, takes the letters, does what they ask and leaves
//! the answers. All requests go out from here; nothing comes in.
//!
//! The work itself is done by the program API of this server (agent.rs):
//! each letter becomes one request to `/api/agent/...` on the loopback
//! address, with a key that exists only in memory. So a letter can do
//! exactly what a program with a key can do (read, and create if allowed;
//! never delete, rename or move), the same names and marks apply, and what
//! it stores is shown as done by the administrator "through" the name set
//! for the mailbox.
//!
//! Off by default. The address, the key, the pace and the rights are set by
//! the administrator on the settings page.

use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use axum::extract::State;
use axum::Json;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::Principal;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::{now, random_bytes, to_hex, Shared};

pub const EVERY_MIN: u64 = 1;
pub const EVERY_MAX: u64 = 3600;
pub const EVERY_DEFAULT: u64 = 10;
const DEFAULT_NAME: &str = "Agent";
const NAME_MAX: usize = 40;
const URL_MAX: usize = 300;

// ---------------------------------------------------------------- state

/// What the settings page shows about the connection.
#[derive(Clone, Default)]
pub struct Status {
    /// "off", "ok" or "error".
    pub state: &'static str,
    /// When the mailbox answered last (Unix seconds).
    pub last_ok: Option<i64>,
    /// When and why the last visit failed: short code plus details for the log.
    pub last_error: Option<(i64, &'static str)>,
    /// Letters handled since the start.
    pub letters: u64,
}

pub struct MailboxState {
    /// Key for this server's own program API. Made at start, kept in
    /// memory only.
    token: String,
    status: Mutex<Status>,
    /// Grows when the settings change, so the visitor notices at once.
    generation: AtomicU64,
}

impl Default for MailboxState {
    fn default() -> Self {
        MailboxState {
            token: format!("fsk_{}", to_hex(&random_bytes(32))),
            status: Mutex::new(Status { state: "off", ..Default::default() }),
            generation: AtomicU64::new(0),
        }
    }
}

impl MailboxState {
    /// True for the key the mailbox visitor itself uses.
    pub fn is_own_key(&self, key: &str) -> bool {
        key.len() == self.token.len() && key.bytes().zip(self.token.bytes()).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn update(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

// -------------------------------------------------------------- settings

/// The mailbox settings as kept in the database.
#[derive(Clone)]
pub struct Config {
    pub on: bool,
    /// Address of the mailbox service, without a slash at the end.
    pub url: String,
    /// Key of the home server for the mailbox.
    key: String,
    /// Seconds between visits.
    pub every: u64,
    /// Written next to the administrator as "through ...".
    pub name: String,
    /// May letters create folders, files and descriptions.
    pub write: bool,
}

impl Config {
    pub fn load(conn: &Connection) -> Config {
        let get = |key: &str| db::get_setting(conn, key).ok().flatten().unwrap_or_default();
        Config {
            on: get("mailbox_on") == "1",
            url: get("mailbox_url"),
            key: reveal(&get("mailbox_key")).unwrap_or_default(),
            every: get("mailbox_every").parse().unwrap_or(EVERY_DEFAULT).clamp(EVERY_MIN, EVERY_MAX),
            name: Some(get("mailbox_name")).filter(|n| !n.is_empty()).unwrap_or_else(|| DEFAULT_NAME.to_string()),
            write: get("mailbox_write") == "1",
        }
    }

    fn ready(&self) -> bool {
        self.on && !self.url.is_empty() && !self.key.is_empty()
    }

    pub fn key_set(&self) -> bool {
        !self.key.is_empty()
    }
}

/// Checks an address typed by the administrator and brings it to one form.
fn clean_url(raw: &str) -> Result<String, ApiError> {
    let url = raw.trim().trim_end_matches('/');
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    let host = rest.map(|r| r.split('/').next().unwrap_or(""));
    let fine = url.chars().count() <= URL_MAX
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || "?#\"<>".contains(c))
        && host.is_some_and(|h| !h.is_empty() && !h.contains('@'));
    if fine {
        Ok(url.to_string())
    } else {
        Err(ApiError::bad("bad_mailbox_url"))
    }
}

// The key has to be sent to the mailbox, so a hash is not enough here.
// Windows encrypts it for this computer (DPAPI): a copied database file
// does not give the key away.

#[cfg(windows)]
mod vault {
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_LOCAL_MACHINE, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    const FLAGS: u32 = CRYPTPROTECT_LOCAL_MACHINE | CRYPTPROTECT_UI_FORBIDDEN;

    fn blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 }
    }

    /// Copies the bytes Windows returned and frees its buffer.
    unsafe fn take(out: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        bytes
    }

    pub fn protect(plain: &[u8]) -> Option<Vec<u8>> {
        let input = blob(plain);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        // SAFETY: the input blob points at `plain`, which lives through the
        // call; the output blob is filled by Windows and freed in `take`.
        unsafe {
            let done = CryptProtectData(&input, null(), null(), null(), null(), FLAGS, &mut out);
            (done != 0).then(|| take(out))
        }
    }

    pub fn unprotect(sealed: &[u8]) -> Option<Vec<u8>> {
        let input = blob(sealed);
        let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: null_mut() };
        // SAFETY: as in `protect`.
        unsafe {
            let done = CryptUnprotectData(&input, null_mut(), null(), null(), null(), FLAGS, &mut out);
            (done != 0).then(|| take(out))
        }
    }
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

/// The key as it is kept in the database.
fn seal(key: &str) -> Option<String> {
    vault::protect(key.as_bytes()).map(|bytes| to_hex(&bytes))
}

fn reveal(stored: &str) -> Option<String> {
    if stored.is_empty() {
        return None;
    }
    String::from_utf8(vault::unprotect(&from_hex(stored)?)?).ok()
}

// ------------------------------------------------- the settings requests

/// The part of `GET /api/admin/settings` about the mailbox.
pub fn settings_json(state: &Shared) -> Value {
    let cfg = Config::load(&state.db());
    let status = state.mailbox.status();
    json!({
        "on": cfg.on,
        "url": cfg.url,
        "key_set": cfg.key_set(),
        "every": cfg.every,
        "name": cfg.name,
        "write": cfg.write,
        "state": if cfg.ready() { status.state } else { "off" },
        "last_ok": status.last_ok,
        "last_error": status.last_error.map(|(at, code)| json!({ "at": at, "code": code })),
        "letters": status.letters,
    })
}

#[derive(Deserialize)]
pub struct MailboxBody {
    on: bool,
    #[serde(default)]
    url: String,
    /// A new key; empty keeps the one that is stored.
    #[serde(default)]
    key: String,
    every: Option<u64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    write: bool,
}

/// `POST /api/admin/mailbox`
pub async fn settings_set(State(state): State<Shared>, user: Principal, Json(body): Json<MailboxBody>) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let before = Config::load(&state.db());
    let url = if body.url.trim().is_empty() && !body.on { String::new() } else { clean_url(&body.url)? };
    let key = body.key.trim();
    if key.len() > 200 || key.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ApiError::bad("bad_mailbox_key"));
    }
    if body.on && key.is_empty() && !before.key_set() {
        return Err(ApiError::bad("mailbox_no_key"));
    }
    let every = body.every.unwrap_or(EVERY_DEFAULT);
    if !(EVERY_MIN..=EVERY_MAX).contains(&every) {
        return Err(ApiError::bad("bad_mailbox_every"));
    }
    let name: String = body.name.chars().filter(|c| !c.is_control()).collect::<String>().trim().chars().take(NAME_MAX).collect();
    let name = if name.is_empty() { DEFAULT_NAME.to_string() } else { name };
    {
        let conn = state.db();
        if !key.is_empty() {
            let sealed = seal(key).ok_or_else(|| ApiError::bad("internal"))?;
            db::set_setting(&conn, "mailbox_key", &sealed)?;
        }
        db::set_setting(&conn, "mailbox_on", if body.on { "1" } else { "0" })?;
        db::set_setting(&conn, "mailbox_url", &url)?;
        db::set_setting(&conn, "mailbox_every", &every.to_string())?;
        db::set_setting(&conn, "mailbox_name", &name)?;
        db::set_setting(&conn, "mailbox_write", if body.write { "1" } else { "0" })?;
        if before.on != body.on {
            db::add_log(&conn, user.actor(), if body.on { "mailbox_on" } else { "mailbox_off" }, "", &url);
        }
    }
    if before.on != body.on || before.url != url {
        crate::log_info!("mailbox: {}", if body.on { format!("on, {url}, every {every} s") } else { "off".to_string() });
    }
    state.mailbox.generation.fetch_add(1, Ordering::Relaxed);
    Ok(Json(json!({ "ok": true, "mailbox": settings_json(&state) })))
}

/// `POST /api/admin/mailbox/check`: one visit right now, to see whether the
/// saved address and key work.
pub async fn check(State(state): State<Shared>, user: Principal) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let cfg = Config::load(&state.db());
    if cfg.url.is_empty() {
        return Err(ApiError::bad("bad_mailbox_url"));
    }
    if !cfg.key_set() {
        return Err(ApiError::bad("mailbox_no_key"));
    }
    let result = tokio::task::spawn_blocking(move || hello(&client(), &cfg)).await.map_err(|_| ApiError::bad("internal"))?;
    match result {
        Ok(answer) => Ok(Json(json!({ "ok": true, "version": answer.get("version") }))),
        Err(trouble) => {
            crate::log_warn!("mailbox check: {} ({})", trouble.code, trouble.detail);
            Err(ApiError::bad(trouble.code))
        }
    }
}

// ------------------------------------------------------------ the visits

/// Why a visit to the mailbox did not work.
struct Trouble {
    /// Short code for the settings page.
    code: &'static str,
    /// Details for the log.
    detail: String,
}

fn client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        // Per read and per write, not for a whole request: a large file
        // may travel for a long time.
        .timeout_read(Duration::from_secs(120))
        .timeout_write(Duration::from_secs(120))
        .redirects(0)
        .user_agent(concat!("fserver/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn enc(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

fn trouble(error: ureq::Error) -> Trouble {
    match error {
        ureq::Error::Status(401, _) => Trouble { code: "mailbox_auth", detail: "the mailbox refused the key".to_string() },
        ureq::Error::Status(status, _) => Trouble { code: "mailbox_bad_answer", detail: format!("the mailbox answered {status}") },
        ureq::Error::Transport(t) => Trouble { code: "mailbox_unreachable", detail: t.to_string() },
    }
}

fn json_of(response: ureq::Response) -> Result<Value, Trouble> {
    response.into_json::<Value>().map_err(|e| Trouble { code: "mailbox_bad_answer", detail: format!("not JSON: {e}") })
}

fn hello(http: &ureq::Agent, cfg: &Config) -> Result<Value, Trouble> {
    let answer = http
        .post(&format!("{}/v1/home/hello", cfg.url))
        .set("Authorization", &format!("Bearer {}", cfg.key))
        .send_json(json!({ "version": env!("CARGO_PKG_VERSION"), "every": cfg.every }))
        .map_err(trouble)
        .and_then(json_of)?;
    if answer.get("ok").and_then(Value::as_bool) == Some(true) && answer.get("protocol").is_some() {
        Ok(answer)
    } else {
        Err(Trouble { code: "mailbox_bad_answer", detail: "this address does not answer like a mailbox".to_string() })
    }
}

/// An error for the author of a letter: code and words.
type Refusal = (String, String);

fn refusal(code: &str, message: impl Into<String>) -> Refusal {
    (code.to_string(), message.into())
}

/// One mailbox, one visit: everything the visitor needs to do a letter.
struct Visit<'a> {
    http: &'a ureq::Agent,
    cfg: &'a Config,
    /// `http://127.0.0.1:<port>` of this server.
    local: String,
    token: &'a str,
    /// The largest file the mailbox takes, as it said in its greeting.
    max_file: Option<u64>,
}

impl Visit<'_> {
    fn remote(&self, method: &str, path: &str) -> ureq::Request {
        self.http.request(method, &format!("{}{path}", self.cfg.url)).set("Authorization", &format!("Bearer {}", self.cfg.key))
    }

    fn own(&self, method: &str, path: &str) -> ureq::Request {
        self.http.request(method, &format!("{}{path}", self.local)).set("Authorization", &format!("Bearer {}", self.token))
    }

    /// Turns the answer of this server's program API into an answer for the letter.
    fn own_answer(result: Result<ureq::Response, ureq::Error>) -> Result<Value, Refusal> {
        match result {
            Ok(response) => response.into_json::<Value>().map_err(|e| refusal("internal", format!("The home server gave an unreadable answer ({e})."))),
            Err(ureq::Error::Status(_, response)) => {
                let body = response.into_json::<Value>().unwrap_or(Value::Null);
                let code = body.get("error").and_then(Value::as_str).unwrap_or("internal");
                // Not every request of the program API words its errors itself.
                let message = body.get("message").and_then(Value::as_str).unwrap_or_else(|| crate::agent::explain(code));
                Err(refusal(code, message))
            }
            Err(ureq::Error::Transport(t)) => Err(refusal("internal", format!("The home server could not reach its own storage ({t})."))),
        }
    }

    fn execute(&self, letter: &Value) -> Result<Value, Refusal> {
        let id = letter.get("id").and_then(Value::as_str).unwrap_or("");
        let command = letter.get("command").and_then(Value::as_str).unwrap_or("");
        let arg = |name: &str| letter.get("args").and_then(|a| a.get(name)).and_then(Value::as_str);
        match command {
            "ping" => Ok(json!({
                "server": "home file server",
                "version": env!("CARGO_PKG_VERSION"),
                "time": crate::agent::iso_utc(now()),
            })),
            "list" => Self::own_answer(self.own("GET", &format!("/api/agent/list?path={}", enc(arg("path").unwrap_or("")))).call()),
            "mkdir" => Self::own_answer(self.own("POST", "/api/agent/mkdir").send_json(json!({ "path": arg("path").unwrap_or("") }))),
            "describe" => {
                let mut body = json!({ "path": arg("path").unwrap_or("") });
                for field in ["title", "description"] {
                    if let Some(text) = arg(field) {
                        body[field] = json!(text);
                    }
                }
                Self::own_answer(self.own("POST", "/api/agent/describe").send_json(body))
            }
            "put" => self.put(id, letter),
            "get" => self.get(id, arg("path").unwrap_or("")),
            other => Err(refusal(
                "unknown_command",
                format!("This home server (version {}) does not know the command \"{other}\".", env!("CARGO_PKG_VERSION")),
            )),
        }
    }

    /// A file the agent left in the mailbox goes into the storage.
    fn put(&self, id: &str, letter: &Value) -> Result<Value, Refusal> {
        let arg = |name: &str| letter.get("args").and_then(|a| a.get(name)).and_then(Value::as_str);
        let file = letter.get("file").cloned().unwrap_or(Value::Null);
        let size = file.get("size").and_then(Value::as_u64).ok_or_else(|| refusal("internal", "The letter has no file."))?;
        let expected = file.get("sha256").and_then(Value::as_str).unwrap_or("");
        let incoming = self
            .remote("GET", &format!("/v1/home/letters/{id}/file"))
            .call()
            .map_err(|e| refusal("internal", format!("The home server could not fetch the file from the mailbox ({}).", trouble(e).detail)))?;
        let mut address = format!("/api/agent/upload?folder={}&name={}", enc(arg("folder").unwrap_or("Default")), enc(arg("name").unwrap_or("")));
        for field in ["title", "description"] {
            if let Some(text) = arg(field) {
                address.push_str(&format!("&{field}={}", enc(text)));
            }
        }
        // The announced length makes this server refuse a file that broke
        // off on the way, instead of storing a part of it.
        let stored = Self::own_answer(
            self.own("PUT", &address)
                .set("Content-Length", &size.to_string())
                .send(incoming.into_reader().take(size)),
        )?;
        if !expected.is_empty() && stored.get("sha256").and_then(Value::as_str) != Some(expected) {
            return Err(refusal(
                "damaged",
                format!(
                    "The file arrived with a wrong checksum. It was stored as \"{}\": send it again and tell your user about the damaged copy.",
                    stored.get("path").and_then(Value::as_str).unwrap_or("?")
                ),
            ));
        }
        Ok(stored)
    }

    /// A file of the storage goes to the mailbox for the agent to fetch.
    fn get(&self, id: &str, path: &str) -> Result<Value, Refusal> {
        let outgoing = match self.own("GET", &format!("/api/agent/download?path={}", enc(path))).call() {
            Ok(response) => response,
            failed => return Self::own_answer(failed),
        };
        let size = outgoing
            .header("Content-Length")
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| refusal("internal", "The home server could not tell the size of the file."))?;
        if let Some(max) = self.max_file.filter(|max| size > *max) {
            return Err(refusal(
                "too_big",
                format!("The file is {size} bytes and the mailbox takes files up to {max} bytes: it cannot travel this way."),
            ));
        }
        // The name people see, if the file has one; else its name on disk.
        let name = outgoing
            .header("Content-Disposition")
            .and_then(|v| v.split("filename*=UTF-8''").nth(1))
            .and_then(|v| percent_encoding::percent_decode_str(v.trim()).decode_utf8().ok().map(|s| s.to_string()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| path.rsplit('/').next().unwrap_or("file").to_string());
        let sent = self
            .remote("PUT", &format!("/v1/home/letters/{id}/file?name={}", enc(&name)))
            .set("Content-Length", &size.to_string())
            .send(outgoing.into_reader().take(size));
        let receipt = match sent {
            Ok(response) => response.into_json::<Value>().unwrap_or(Value::Null),
            Err(ureq::Error::Status(_, response)) => {
                let body = response.into_json::<Value>().unwrap_or(Value::Null);
                let code = body.get("error").and_then(Value::as_str).unwrap_or("internal");
                let message = body.get("message").and_then(Value::as_str).unwrap_or("The mailbox refused the file.");
                return Err(refusal(code, message));
            }
            Err(e) => return Err(refusal("internal", format!("The file did not reach the mailbox ({}). Ask again.", trouble(e).detail))),
        };
        Ok(json!({ "name": name, "size": receipt.get("size").cloned().unwrap_or(json!(size)), "sha256": receipt.get("sha256") }))
    }

    /// Takes the waiting letters and does them. Returns how many.
    fn run(&self) -> Result<usize, Trouble> {
        let taken = self.remote("GET", &format!("/v1/home/next?every={}", self.cfg.every)).call().map_err(trouble).and_then(json_of)?;
        let letters = taken
            .get("letters")
            .and_then(Value::as_array)
            .ok_or_else(|| Trouble { code: "mailbox_bad_answer", detail: "no list of letters in the answer".to_string() })?;
        for letter in letters {
            let id = letter.get("id").and_then(Value::as_str).unwrap_or("");
            let command = letter.get("command").and_then(Value::as_str).unwrap_or("?");
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
                continue;
            }
            let verdict = match self.execute(letter) {
                Ok(answer) => {
                    crate::log_info!("mailbox: letter {id} ({command}) done");
                    json!({ "ok": true, "answer": answer })
                }
                Err((code, message)) => {
                    crate::log_info!("mailbox: letter {id} ({command}) refused: {code}");
                    json!({ "ok": false, "error": { "code": code, "message": message } })
                }
            };
            self.remote("POST", &format!("/v1/home/letters/{id}/answer")).send_json(verdict).map_err(trouble)?;
        }
        Ok(letters.len())
    }
}

/// Sleeps in short steps and returns early when the settings change.
fn pause(state: &Shared, seconds: u64, generation: u64) {
    for _ in 0..seconds.max(1) * 5 {
        if state.mailbox.generation.load(Ordering::Relaxed) != generation {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Starts the thread that visits the mailbox. It lives as long as the
/// program; while the mailbox is switched off it only looks at the
/// settings now and then.
pub fn start(state: Shared) {
    let spawned = std::thread::Builder::new().name("mailbox".to_string()).spawn(move || {
        let http = client();
        // The address and key the mailbox was greeted with.
        let mut greeted: Option<(String, String)> = None;
        let mut max_file: Option<u64> = None;
        let mut failing = false;
        loop {
            let generation = state.mailbox.generation.load(Ordering::Relaxed);
            let cfg = Config::load(&state.db());
            let port = state.port.load(Ordering::Relaxed);
            if !cfg.ready() || port == 0 {
                greeted = None;
                failing = false;
                state.mailbox.update(|s| s.state = "off");
                pause(&state, 2, generation);
                continue;
            }
            let who = (cfg.url.clone(), cfg.key.clone());
            let greeting = if greeted.as_ref() == Some(&who) {
                Ok(())
            } else {
                hello(&http, &cfg).map(|answer| max_file = answer.get("max_file_bytes").and_then(Value::as_u64))
            };
            let visit = Visit { http: &http, cfg: &cfg, local: format!("http://127.0.0.1:{port}"), token: &state.mailbox.token, max_file };
            let result = greeting.and_then(|_| visit.run());
            match result {
                Ok(done) => {
                    if greeted.as_ref() != Some(&who) || failing {
                        crate::log_info!("mailbox: connected to {}", cfg.url);
                    }
                    greeted = Some(who);
                    failing = false;
                    state.mailbox.update(|s| {
                        s.state = "ok";
                        s.last_ok = Some(now());
                        s.letters += done as u64;
                    });
                    // A full hand means more may wait: come again at once.
                    if done == 0 {
                        pause(&state, cfg.every, generation);
                    }
                }
                Err(t) => {
                    // Said once, not on every visit while the trouble lasts.
                    if !failing {
                        crate::log_warn!("mailbox: {} ({})", t.code, t.detail);
                    }
                    failing = true;
                    // Greet again next time: letters taken and not answered
                    // go back to the queue then.
                    greeted = None;
                    state.mailbox.update(|s| {
                        s.state = "error";
                        s.last_error = Some((now(), t.code));
                    });
                    pause(&state, cfg.every.max(5), generation);
                }
            }
        }
    });
    if let Err(e) = spawned {
        crate::log_error!("mailbox: the visitor did not start: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(clean_url(" https://box.example.com/ ").ok().as_deref(), Some("https://box.example.com"));
        assert_eq!(clean_url("https://example.com/mailbox").ok().as_deref(), Some("https://example.com/mailbox"));
        assert_eq!(clean_url("http://127.0.0.1:8787").ok().as_deref(), Some("http://127.0.0.1:8787"));
        for bad in ["", "box.example.com", "ftp://x", "https://", "https://a b", "https://user@host", "https://x/?a=1", "https://x/#a"] {
            assert!(clean_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_key_is_kept_encrypted() {
        let sealed = seal("fmh_0123456789abcdef").expect("Windows encrypts");
        assert!(!sealed.contains("fmh_") && sealed.len() > 60);
        assert_eq!(reveal(&sealed).as_deref(), Some("fmh_0123456789abcdef"));
        assert_eq!(reveal(""), None);
        assert_eq!(reveal("zz"), None);
        assert_eq!(reveal("00ff00ff"), None);
    }

    #[test]
    fn own_key() {
        let state = MailboxState::default();
        let key = state.token.clone();
        assert!(state.is_own_key(&key));
        assert!(!state.is_own_key(&key[..key.len() - 1]));
        assert!(!state.is_own_key(&format!("{}0", &key[..key.len() - 1])) || key.ends_with('0'));
    }
}
