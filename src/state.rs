//! Shared application state.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rusqlite::Connection;

use crate::error::{ApiError, ApiResult};
use crate::mdns::Mdns;

/// Wrong attempts in a row allowed from one device before a pause.
pub const MAX_FAILS: u32 = 5;
/// Length of the pause after too many wrong attempts.
pub const LOCK_SECS: u64 = 60;

/// How many unfinished uploads are remembered for the page to ask about.
const UPLOAD_FAILURES_KEPT: usize = 64;

/// What the server knows about an upload that did not finish. The browser
/// often cannot show the answer to a broken upload, so the page asks again.
pub struct UploadFailure {
    id: String,
    pub code: &'static str,
    pub received: u64,
}

#[derive(Default)]
pub struct Lockout {
    fails: u32,
    until: Option<Instant>,
}

pub struct AppState {
    db: Mutex<Connection>,
    root: RwLock<Option<PathBuf>>,
    /// Server secret used to sign direct file links.
    pub secret: Vec<u8>,
    lockouts: Mutex<HashMap<IpAddr, Lockout>>,
    upload_failures: Mutex<VecDeque<UploadFailure>>,
    /// State of the programs that work with a key (see agent.rs).
    pub agent: crate::agent::AgentState,
    /// The mailbox on a trusted server and its visitor (see mailbox.rs).
    pub mailbox: crate::mailbox::MailboxState,
    /// What the storage holds, kept ready (see index.rs).
    pub index: crate::index::Index,
    pub mdns: Mutex<Mdns>,
    pub port: AtomicU16,
    setup_done: AtomicBool,
}

pub type Shared = Arc<AppState>;

impl AppState {
    pub fn new(db: Connection, root: Option<PathBuf>, secret: Vec<u8>, setup_done: bool) -> Self {
        AppState {
            db: Mutex::new(db),
            root: RwLock::new(root),
            secret,
            lockouts: Mutex::new(HashMap::new()),
            upload_failures: Mutex::new(VecDeque::new()),
            agent: Default::default(),
            mailbox: Default::default(),
            index: Default::default(),
            mdns: Mutex::new(Mdns::disabled()),
            port: AtomicU16::new(0),
            setup_done: AtomicBool::new(setup_done),
        }
    }

    /// Remembers why the upload with this id (made up by the page) failed.
    pub fn note_upload_failure(&self, id: &str, code: &'static str, received: u64) {
        if id.is_empty() || id.len() > 64 {
            return;
        }
        let mut list = self.upload_failures.lock().unwrap_or_else(|e| e.into_inner());
        if list.iter().any(|f| f.id == id) {
            return;
        }
        if list.len() >= UPLOAD_FAILURES_KEPT {
            list.pop_front();
        }
        list.push_back(UploadFailure { id: id.to_string(), code, received });
    }

    /// The error code and the bytes received of a failed upload, if known.
    pub fn upload_failure(&self, id: &str) -> Option<(&'static str, u64)> {
        let list = self.upload_failures.lock().unwrap_or_else(|e| e.into_inner());
        list.iter().find(|f| f.id == id).map(|f| (f.code, f.received))
    }

    pub fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The storage folder, or an error while the first-run setup is pending.
    pub fn root(&self) -> ApiResult<PathBuf> {
        self.root
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(ApiError::setup_required)
    }

    pub fn set_root(&self, root: PathBuf) {
        *self.root.write().unwrap_or_else(|e| e.into_inner()) = Some(root);
    }

    pub fn setup_done(&self) -> bool {
        self.setup_done.load(Ordering::Relaxed)
    }

    pub fn mark_setup_done(&self) {
        self.setup_done.store(true, Ordering::Relaxed);
    }

    /// Seconds left of the pause for this device, if it is paused now.
    pub fn lock_remaining(&self, ip: IpAddr) -> Option<u64> {
        let map = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        let until = map.get(&ip)?.until?;
        let now = Instant::now();
        (until > now).then(|| (until - now).as_secs().max(1))
    }

    /// Counts a login attempt before the secret is checked, so a burst of
    /// parallel requests cannot get more tries than allowed.
    /// Returns the attempt number, or the seconds left if the device is paused.
    pub fn begin_attempt(&self, ip: IpAddr) -> Result<u32, u64> {
        let mut map = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        let entry = map.entry(ip).or_default();
        if let Some(until) = entry.until {
            if until > now {
                return Err((until - now).as_secs().max(1));
            }
            entry.until = None;
            entry.fails = 0;
        }
        if entry.fails >= MAX_FAILS {
            entry.until = Some(now + Duration::from_secs(LOCK_SECS));
            return Err(LOCK_SECS);
        }
        entry.fails += 1;
        Ok(entry.fails)
    }

    /// Records a failed attempt. Returns the pause in seconds when this
    /// attempt used up the last try.
    pub fn attempt_failed(&self, ip: IpAddr, attempt: u32) -> Option<u64> {
        if attempt < MAX_FAILS {
            return None;
        }
        let mut map = self.lockouts.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.entry(ip).or_default();
        if entry.until.is_none() {
            entry.until = Some(Instant::now() + Duration::from_secs(LOCK_SECS));
        }
        Some(LOCK_SECS)
    }

    pub fn attempt_succeeded(&self, ip: IpAddr) {
        self.lockouts.lock().unwrap_or_else(|e| e.into_inner()).remove(&ip);
    }
}

/// Folder that holds the executable, the database and the log.
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Current time as Unix seconds.
pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).expect("system random generator is not available");
    buf
}
