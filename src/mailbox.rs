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
//! The mailbox is reached in one of two ways: at an address (HTTP or
//! HTTPS), visited every few seconds, or through an SSH tunnel (tunnel.rs),
//! where one request always hangs at the mailbox and a letter is taken the
//! moment it arrives.
//!
//! Off by default. The way in, the key, the pace and the rights are set by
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
use crate::tunnel;

pub const EVERY_MIN: u64 = 1;
pub const EVERY_MAX: u64 = 3600;
pub const EVERY_DEFAULT: u64 = 10;
const DEFAULT_NAME: &str = "Agent";
const NAME_MAX: usize = 40;
const URL_MAX: usize = 300;
const SSH_PORT_DEFAULT: u16 = 22;
/// Where the mailbox listens on its server unless the settings say otherwise.
const SSH_TARGET_DEFAULT: &str = "127.0.0.1:8787";
const KEY_PATH_MAX: usize = 500;
/// The largest key file taken from the page. Real keys are a few kilobytes.
const KEY_TEXT_MAX: usize = 32 * 1024;
const KEY_NAME_MAX: usize = 100;
/// How long one request hangs at the mailbox when the connection is steady.
const WAIT_SECONDS: u64 = 25;
/// Pause before the SSH connection is tried again after it broke.
const SSH_RETRY_SECONDS: u64 = 10;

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
    /// The open SSH tunnel and what it was opened with. It lives here, not
    /// in the visitor, so that new settings can close it under a request
    /// that hangs at the mailbox.
    link: Mutex<Option<(tunnel::Params, tunnel::Tunnel)>>,
}

impl Default for MailboxState {
    fn default() -> Self {
        MailboxState {
            token: format!("fsk_{}", to_hex(&random_bytes(32))),
            status: Mutex::new(Status { state: "off", ..Default::default() }),
            generation: AtomicU64::new(0),
            link: Mutex::new(None),
        }
    }
}

impl MailboxState {
    fn link(&self) -> std::sync::MutexGuard<'_, Option<(tunnel::Params, tunnel::Tunnel)>> {
        self.link.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close_link(&self) {
        // Taken out first: the tunnel is closed outside the lock.
        let old = self.link().take();
        drop(old);
    }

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
    /// True: through an SSH tunnel. False: at the address above.
    pub ssh_mode: bool,
    pub ssh: Ssh,
}

/// The SSH part of the settings.
#[derive(Clone, Default)]
pub struct Ssh {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// True: sign in with a password. False: with a key file.
    pub by_password: bool,
    /// The key file on this computer; empty when the key was chosen on the
    /// page and is kept here.
    pub key_path: String,
    /// A key chosen on the page: its text, and the name of the file it came from.
    key_text: String,
    pub key_name: String,
    /// The password, or the passphrase of the key file.
    secret: String,
    /// Where the mailbox listens, seen from the server: "host:port".
    pub target: String,
    /// Fingerprint of the server key, remembered at the first connection.
    pub server_key: String,
}

impl Ssh {
    fn complete(&self) -> bool {
        !self.host.is_empty() && !self.user.is_empty() && if self.by_password { !self.secret.is_empty() } else { !self.key_path.is_empty() || !self.key_text.is_empty() }
    }

    /// "user@host:port" for the log and the journal.
    fn label(&self) -> String {
        format!("{}@{}:{} (SSH)", self.user, self.host, self.port)
    }

    fn params(&self) -> tunnel::Params {
        let (target_host, target_port) = split_target(&self.target).unwrap_or_else(|| ("127.0.0.1".to_string(), 8787));
        tunnel::Params {
            host: self.host.clone(),
            port: self.port,
            user: self.user.clone(),
            auth: if self.by_password {
                tunnel::Auth::Password(self.secret.clone())
            } else {
                tunnel::Auth::Key {
                    path: self.key_path.clone(),
                    text: Some(self.key_text.clone()).filter(|t| !t.is_empty()),
                    passphrase: Some(self.secret.clone()).filter(|s| !s.is_empty()),
                }
            },
            target_host,
            target_port,
            known_key: Some(self.server_key.clone()).filter(|k| !k.is_empty()),
        }
    }
}

/// "host:port" in two parts.
fn split_target(text: &str) -> Option<(String, u16)> {
    let (host, port) = text.trim().rsplit_once(':')?;
    let port = port.parse::<u16>().ok().filter(|p| *p > 0)?;
    let fine = !host.is_empty() && host.len() <= 255 && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c));
    fine.then(|| (host.to_string(), port))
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
            ssh_mode: get("mailbox_mode") == "ssh",
            ssh: Ssh {
                host: get("mailbox_ssh_host"),
                port: get("mailbox_ssh_port").parse().unwrap_or(SSH_PORT_DEFAULT),
                user: get("mailbox_ssh_user"),
                by_password: get("mailbox_ssh_auth") == "password",
                key_path: get("mailbox_ssh_key_path"),
                key_text: reveal(&get("mailbox_ssh_key_data")).unwrap_or_default(),
                key_name: get("mailbox_ssh_key_name"),
                secret: reveal(&get("mailbox_ssh_secret")).unwrap_or_default(),
                target: Some(get("mailbox_ssh_target")).filter(|t| !t.is_empty()).unwrap_or_else(|| SSH_TARGET_DEFAULT.to_string()),
                server_key: get("mailbox_ssh_server_key"),
            },
        }
    }

    fn ready(&self) -> bool {
        self.on && !self.key.is_empty() && if self.ssh_mode { self.ssh.complete() } else { !self.url.is_empty() }
    }

    /// Where the mailbox is, for the log and the journal.
    fn label(&self) -> String {
        if self.ssh_mode {
            self.ssh.label()
        } else {
            self.url.clone()
        }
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
        "mode": if cfg.ssh_mode { "ssh" } else { "direct" },
        "ssh": {
            "host": cfg.ssh.host,
            "port": cfg.ssh.port,
            "user": cfg.ssh.user,
            "auth": if cfg.ssh.by_password { "password" } else { "key" },
            "key_path": cfg.ssh.key_path,
            "key_stored": !cfg.ssh.key_text.is_empty(),
            "key_name": cfg.ssh.key_name,
            "secret_set": !cfg.ssh.secret.is_empty(),
            "target": cfg.ssh.target,
            "server_key": cfg.ssh.server_key,
        },
        "ready": cfg.ready(),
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
    /// "direct" (an address) or "ssh". Left out: stays as it is.
    mode: Option<String>,
    #[serde(default)]
    ssh_host: String,
    ssh_port: Option<u32>,
    #[serde(default)]
    ssh_user: String,
    /// "key" or "password".
    #[serde(default)]
    ssh_auth: String,
    #[serde(default)]
    ssh_key_path: String,
    /// The content of a key file chosen on the page, and the name of that
    /// file. Empty: the path above, or the key that is stored already.
    #[serde(default)]
    ssh_key_text: String,
    #[serde(default)]
    ssh_key_name: String,
    /// A new password or passphrase; empty keeps the one that is stored.
    #[serde(default)]
    ssh_secret: String,
    #[serde(default)]
    ssh_target: String,
    /// Forget the remembered key of the server: the next connection
    /// remembers the key it sees.
    #[serde(default)]
    ssh_forget_server: bool,
}

/// What a saved form does to the key the home server signs in with.
enum KeyChange {
    /// The key that is set already stays.
    Keep,
    /// A file on this computer.
    Path(String),
    /// A key chosen on the page, kept in the database.
    Text { text: String, name: String },
}

/// The SSH fields of the form, checked. `secret` is `None` when the stored
/// one stays.
struct SshInput {
    ssh: Ssh,
    key: KeyChange,
    secret: Option<String>,
}

fn check_ssh(body: &MailboxBody, before: &Ssh) -> Result<SshInput, ApiError> {
    let host = body.ssh_host.trim().to_string();
    let port = body.ssh_port.unwrap_or(u32::from(SSH_PORT_DEFAULT));
    let host_fine = !host.is_empty() && host.len() <= 255 && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c));
    if !host_fine || !(1..=65535).contains(&port) {
        return Err(ApiError::bad("bad_mailbox_ssh_host"));
    }
    let user = body.ssh_user.trim().to_string();
    if user.is_empty() || user.chars().count() > 64 || user.chars().any(|c| c.is_whitespace() || c.is_control() || "@:/\\".contains(c)) {
        return Err(ApiError::bad("bad_mailbox_ssh_user"));
    }
    let by_password = body.ssh_auth == "password";
    // A path copied from Explorer comes in quotes.
    let key_path = body.ssh_key_path.trim().trim_matches('"').trim().to_string();
    let key = if by_password {
        KeyChange::Keep
    } else if !body.ssh_key_text.trim().is_empty() {
        // A file chosen on the page wins over a typed path.
        if body.ssh_key_text.len() > KEY_TEXT_MAX {
            return Err(ApiError::bad("mailbox_ssh_key_big"));
        }
        if !tunnel::looks_like_private_key(&body.ssh_key_text) {
            return Err(ApiError::bad("mailbox_ssh_key_bad"));
        }
        // Only the name, whatever folder the browser may have sent with it.
        let name = body.ssh_key_name.rsplit(['/', '\\']).next().unwrap_or("");
        let name: String = name.chars().filter(|c| !c.is_control()).take(KEY_NAME_MAX).collect::<String>().trim().to_string();
        KeyChange::Text {
            text: format!("{}\n", body.ssh_key_text.replace("\r\n", "\n").trim()),
            name: if name.is_empty() { "key".to_string() } else { name },
        }
    } else if !key_path.is_empty() {
        if key_path.chars().count() > KEY_PATH_MAX || key_path.chars().any(char::is_control) {
            return Err(ApiError::bad("bad_mailbox_ssh_key_path"));
        }
        if !std::path::Path::new(&key_path).is_file() {
            return Err(ApiError::bad("mailbox_ssh_key_file"));
        }
        // The same path as before with a stored key next to it cannot
        // happen: a stored key empties the path.
        KeyChange::Path(key_path)
    } else if !before.key_text.is_empty() {
        KeyChange::Keep
    } else {
        return Err(ApiError::bad("bad_mailbox_ssh_key_path"));
    };
    if body.ssh_secret.chars().count() > 500 || body.ssh_secret.chars().any(char::is_control) {
        return Err(ApiError::bad("mailbox_ssh_no_password"));
    }
    // The stored password or passphrase belongs to one way of signing in
    // and one key file: with another one it is dropped.
    let same_key = match &key {
        KeyChange::Keep => true,
        KeyChange::Path(path) => before.key_text.is_empty() && before.key_path == *path,
        KeyChange::Text { .. } => false,
    };
    let same_login = before.by_password == by_password && (by_password || same_key);
    let secret = if !body.ssh_secret.is_empty() {
        Some(body.ssh_secret.clone())
    } else if same_login {
        None
    } else {
        Some(String::new())
    };
    if by_password && secret.as_deref().unwrap_or(&before.secret).is_empty() {
        return Err(ApiError::bad("mailbox_ssh_no_password"));
    }
    let target = if body.ssh_target.trim().is_empty() { SSH_TARGET_DEFAULT.to_string() } else { body.ssh_target.trim().to_string() };
    if split_target(&target).is_none() {
        return Err(ApiError::bad("bad_mailbox_ssh_target"));
    }
    // Another server has another key.
    let same_server = before.host == host && u32::from(before.port) == port && !body.ssh_forget_server;
    Ok(SshInput {
        ssh: Ssh {
            host,
            port: port as u16,
            user,
            by_password,
            // The key fields are stored from `key` below.
            key_path: String::new(),
            key_text: String::new(),
            key_name: String::new(),
            secret: String::new(),
            target,
            server_key: if same_server { before.server_key.clone() } else { String::new() },
        },
        key,
        secret,
    })
}

/// `POST /api/admin/mailbox`
pub async fn settings_set(State(state): State<Shared>, user: Principal, Json(body): Json<MailboxBody>) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let before = Config::load(&state.db());
    let ssh_mode = match body.mode.as_deref() {
        Some("ssh") => true,
        Some("direct") => false,
        Some(_) => return Err(ApiError::bad("bad_request")),
        None => before.ssh_mode,
    };
    // Only the fields of the chosen way are checked and stored; the other
    // way keeps what it had.
    let url = if ssh_mode {
        before.url.clone()
    } else if body.url.trim().is_empty() && !body.on {
        String::new()
    } else {
        clean_url(&body.url)?
    };
    // A page that does not name the way knows nothing of the SSH fields.
    // And a mailbox that is being switched off may have them empty.
    let ssh_given = body.mode.is_some() && (body.on || !body.ssh_host.trim().is_empty());
    let ssh = if ssh_mode && ssh_given { Some(check_ssh(&body, &before.ssh)?) } else { None };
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
        db::set_setting(&conn, "mailbox_mode", if ssh_mode { "ssh" } else { "direct" })?;
        if let Some(input) = &ssh {
            db::set_setting(&conn, "mailbox_ssh_host", &input.ssh.host)?;
            db::set_setting(&conn, "mailbox_ssh_port", &input.ssh.port.to_string())?;
            db::set_setting(&conn, "mailbox_ssh_user", &input.ssh.user)?;
            db::set_setting(&conn, "mailbox_ssh_auth", if input.ssh.by_password { "password" } else { "key" })?;
            match &input.key {
                KeyChange::Keep => {}
                KeyChange::Path(path) => {
                    db::set_setting(&conn, "mailbox_ssh_key_path", path)?;
                    db::set_setting(&conn, "mailbox_ssh_key_data", "")?;
                    db::set_setting(&conn, "mailbox_ssh_key_name", "")?;
                }
                KeyChange::Text { text, name } => {
                    db::set_setting(&conn, "mailbox_ssh_key_path", "")?;
                    db::set_setting(&conn, "mailbox_ssh_key_data", &seal(text).ok_or_else(|| ApiError::bad("internal"))?)?;
                    db::set_setting(&conn, "mailbox_ssh_key_name", name)?;
                }
            }
            db::set_setting(&conn, "mailbox_ssh_target", &input.ssh.target)?;
            db::set_setting(&conn, "mailbox_ssh_server_key", &input.ssh.server_key)?;
            match input.secret.as_deref() {
                Some("") => db::set_setting(&conn, "mailbox_ssh_secret", "")?,
                Some(secret) => db::set_setting(&conn, "mailbox_ssh_secret", &seal(secret).ok_or_else(|| ApiError::bad("internal"))?)?,
                None => {}
            }
        }
    }
    let after = Config::load(&state.db());
    if before.on != body.on {
        db::add_log(&state.db(), user.actor(), if body.on { "mailbox_on" } else { "mailbox_off" }, "", &after.label());
    }
    if before.on != body.on || before.label() != after.label() {
        crate::log_info!("mailbox: {}", if body.on { format!("on, {}", after.label()) } else { "off".to_string() });
    }
    state.mailbox.generation.fetch_add(1, Ordering::Relaxed);
    // A request hanging at the mailbox ends here; the visitor starts over
    // with the new settings.
    state.mailbox.close_link();
    Ok(Json(json!({ "ok": true, "mailbox": settings_json(&state) })))
}

/// `POST /api/admin/mailbox/check`: one visit right now, to see whether the
/// saved address and key work.
pub async fn check(State(state): State<Shared>, user: Principal) -> ApiResult<Json<Value>> {
    user.require_admin()?;
    let cfg = Config::load(&state.db());
    if !cfg.key_set() {
        return Err(ApiError::bad("mailbox_no_key"));
    }
    let failed = |code: &'static str, detail: &str| {
        crate::log_warn!("mailbox check: {code} ({detail})");
        ApiError::bad(code)
    };
    // Through SSH the check opens a tunnel of its own and closes it again.
    let mut link = None;
    let base = if cfg.ssh_mode {
        if !cfg.ssh.complete() {
            return Err(ApiError::bad("bad_mailbox_ssh_host"));
        }
        let opened = tunnel::open(&cfg.ssh.params()).await.map_err(|fault| failed(fault.code, &fault.detail))?;
        remember_server(&state, &cfg, &opened.server_key);
        let base = format!("http://127.0.0.1:{}", opened.port);
        link = Some(opened);
        base
    } else if cfg.url.is_empty() {
        return Err(ApiError::bad("bad_mailbox_url"));
    } else {
        cfg.url.clone()
    };
    let (key, every) = (cfg.key.clone(), cfg.every);
    let result = tokio::task::spawn_blocking(move || hello(&client(), &base, &key, every)).await.map_err(|_| ApiError::bad("internal"))?;
    drop(link);
    match result {
        Ok(answer) => {
            // A visitor that waits after a refusal tries again right now.
            if state.mailbox.status().state != "ok" {
                state.mailbox.generation.fetch_add(1, Ordering::Relaxed);
            }
            Ok(Json(json!({ "ok": true, "version": answer.get("version") })))
        }
        Err(trouble) => Err(failed(trouble.code, &trouble.detail)),
    }
}

/// Keeps the key a server showed at its first connection, to compare the
/// later ones with it.
fn remember_server(state: &Shared, cfg: &Config, server_key: &str) {
    if server_key.is_empty() {
        return;
    }
    let conn = state.db();
    // The settings may have changed while the connection was being made:
    // the key belongs to the server it came from, not to a new address.
    let current = Config::load(&conn).ssh;
    if current.host == cfg.ssh.host && current.port == cfg.ssh.port && current.server_key.is_empty() {
        let _ = db::set_setting(&conn, "mailbox_ssh_server_key", server_key);
        crate::log_info!("mailbox: the key of {}:{} is remembered: {server_key}", cfg.ssh.host, cfg.ssh.port);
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

fn hello(http: &ureq::Agent, base: &str, key: &str, every: u64) -> Result<Value, Trouble> {
    let answer = http
        .post(&format!("{base}/v1/home/hello"))
        .set("Authorization", &format!("Bearer {key}"))
        .send_json(json!({ "version": env!("CARGO_PKG_VERSION"), "every": every }))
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
    /// Where the mailbox answers: its address, or the local end of the tunnel.
    base: &'a str,
    /// Seconds a request for letters may hang at the mailbox; 0: ask and leave.
    wait: u64,
    /// `http://127.0.0.1:<port>` of this server.
    local: String,
    token: &'a str,
    /// The largest file the mailbox takes, as it said in its greeting.
    max_file: Option<u64>,
}

impl Visit<'_> {
    fn remote(&self, method: &str, path: &str) -> ureq::Request {
        self.http.request(method, &format!("{}{path}", self.base)).set("Authorization", &format!("Bearer {}", self.cfg.key))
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

    /// Takes the waiting letters and does them. Returns how many, or
    /// `None` when the settings changed while the request was hanging: the
    /// letters it brought are then left alone and go back to the queue.
    fn run(&self, still_wanted: impl Fn() -> bool) -> Result<Option<usize>, Trouble> {
        let mut address = format!("/v1/home/next?every={}", self.cfg.every);
        if self.wait > 0 {
            address.push_str(&format!("&wait={}", self.wait));
        }
        let taken = self.remote("GET", &address).call().map_err(trouble).and_then(json_of)?;
        let letters = taken
            .get("letters")
            .and_then(Value::as_array)
            .ok_or_else(|| Trouble { code: "mailbox_bad_answer", detail: "no list of letters in the answer".to_string() })?;
        if !still_wanted() {
            // A greeting puts what was just taken back into the queue: with
            // the mailbox switched off meanwhile, nobody else would.
            if !letters.is_empty() {
                let _ = hello(self.http, self.base, &self.cfg.key, self.cfg.every);
            }
            return Ok(None);
        }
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
        Ok(Some(letters.len()))
    }
}

/// Seconds until the next try after a tunnel that did not open. A server
/// counts refused sign-ins and bans the address that keeps trying, so a
/// refusal is tried again rarely; new settings and a passed "Check the
/// connection" end the wait at once.
fn retry_after(code: &str) -> u64 {
    match code {
        "mailbox_ssh_auth" => 300,
        "mailbox_ssh_host_changed" => 60,
        _ => SSH_RETRY_SECONDS,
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
    // The tunnel is asynchronous and lives on the runtime of the server;
    // the visits themselves are plain blocking requests on their own thread.
    let runtime = tokio::runtime::Handle::current();
    let spawned = std::thread::Builder::new().name("mailbox".to_string()).spawn(move || {
        let http = client();
        // The place and key the mailbox was greeted with.
        let mut greeted: Option<(String, String)> = None;
        let mut max_file: Option<u64> = None;
        // The longest wait the mailbox offers; 0: it knows only visits.
        let mut wait_max = 0u64;
        let mut failing = false;
        loop {
            let generation = state.mailbox.generation.load(Ordering::Relaxed);
            let cfg = Config::load(&state.db());
            let port = state.port.load(Ordering::Relaxed);
            if !cfg.ready() || port == 0 {
                state.mailbox.close_link();
                greeted = None;
                failing = false;
                state.mailbox.update(|s| s.state = "off");
                pause(&state, 2, generation);
                continue;
            }
            // Said once, not on every try while the trouble lasts.
            let report = |failing: &mut bool, code: &'static str, detail: &str| {
                if !*failing {
                    crate::log_warn!("mailbox: {code} ({detail})");
                }
                *failing = true;
                state.mailbox.update(|s| {
                    s.state = "error";
                    s.last_error = Some((now(), code));
                });
            };

            let base = if cfg.ssh_mode {
                let params = cfg.ssh.params();
                let open_port = state.mailbox.link().as_ref().filter(|(with, tunnel)| *with == params && tunnel.alive()).map(|(_, tunnel)| tunnel.port);
                let local_port = match open_port {
                    Some(port) => port,
                    None => {
                        // The old connection is closed before a new one is made.
                        state.mailbox.close_link();
                        greeted = None;
                        match runtime.block_on(tunnel::open(&params)) {
                            Ok(opened) => {
                                remember_server(&state, &cfg, &opened.server_key);
                                let local_port = opened.port;
                                let mut with = params;
                                with.known_key = Some(opened.server_key.clone());
                                // New settings may have come while it was opening.
                                if state.mailbox.generation.load(Ordering::Relaxed) != generation {
                                    continue;
                                }
                                *state.mailbox.link() = Some((with, opened));
                                local_port
                            }
                            Err(fault) => {
                                report(&mut failing, fault.code, &fault.detail);
                                pause(&state, retry_after(fault.code), generation);
                                continue;
                            }
                        }
                    }
                };
                format!("http://127.0.0.1:{local_port}")
            } else {
                state.mailbox.close_link();
                cfg.url.clone()
            };

            let who = (base.clone(), cfg.key.clone());
            let greeting = if greeted.as_ref() == Some(&who) {
                Ok(())
            } else {
                hello(&http, &base, &cfg.key, cfg.every).map(|answer| {
                    max_file = answer.get("max_file_bytes").and_then(Value::as_u64);
                    wait_max = answer.get("wait_max").and_then(Value::as_u64).unwrap_or(0);
                })
            };
            // A steady connection lets a request hang at the mailbox, so a
            // letter is taken the moment it comes.
            let wait = if cfg.ssh_mode { wait_max.min(WAIT_SECONDS) } else { 0 };
            if greeting.is_ok() && (greeted.as_ref() != Some(&who) || failing) {
                // Said before the first request for letters, which may hang.
                crate::log_info!("mailbox: connected to {}{}", cfg.label(), if wait > 0 { ", letters are taken at once" } else { "" });
                greeted = Some(who.clone());
                failing = false;
                state.mailbox.update(|s| {
                    s.state = "ok";
                    s.last_ok = Some(now());
                });
            }
            let visit = Visit { http: &http, cfg: &cfg, base: &base, wait, local: format!("http://127.0.0.1:{port}"), token: &state.mailbox.token, max_file };
            let unchanged = || state.mailbox.generation.load(Ordering::Relaxed) == generation;
            match greeting.and_then(|_| visit.run(unchanged)) {
                Ok(done) => {
                    state.mailbox.update(|s| {
                        s.state = "ok";
                        s.last_ok = Some(now());
                        s.letters += done.unwrap_or(0) as u64;
                    });
                    match done {
                        // The settings changed under a hanging request:
                        // greet again, so its letters return to the queue.
                        None => greeted = None,
                        // Nothing came. With a hanging request the wait
                        // was the pause already.
                        Some(0) if wait == 0 => pause(&state, cfg.every, generation),
                        // A full hand means more may wait: come again at once.
                        Some(_) => {}
                    }
                }
                Err(t) => {
                    greeted = None;
                    // New settings closed the tunnel under the request:
                    // not a fault, start over with them.
                    if !unchanged() {
                        continue;
                    }
                    // Through SSH "no answer" has two different reasons.
                    let tunnel_alive = state.mailbox.link().as_ref().map(|(_, tunnel)| tunnel.alive());
                    let code = match (tunnel_alive, t.code) {
                        (Some(true), "mailbox_unreachable") => "mailbox_ssh_forward",
                        (Some(false), "mailbox_unreachable") => "mailbox_ssh_unreachable",
                        (_, code) => code,
                    };
                    report(&mut failing, code, &t.detail);
                    // The mailbox is greeted again next time: letters taken
                    // and not answered go back to the queue then.
                    pause(&state, if cfg.ssh_mode { SSH_RETRY_SECONDS } else { cfg.every.max(5) }, generation);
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
    fn places_of_the_mailbox_on_the_server() {
        assert_eq!(split_target("127.0.0.1:8787"), Some(("127.0.0.1".to_string(), 8787)));
        assert_eq!(split_target(" localhost:80 "), Some(("localhost".to_string(), 80)));
        for bad in ["", "127.0.0.1", ":8787", "host:0", "host:99999", "a b:80", "host:port"] {
            assert_eq!(split_target(bad), None, "{bad}");
        }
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
