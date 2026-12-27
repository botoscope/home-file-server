//! The index of the storage: every file and folder written down in the
//! database, and the size and number of files of every folder kept ready.
//!
//! The disk is the truth, but asking it is slow: finding a file by name or
//! telling how much a folder holds means walking everything below. A
//! storage can be a whole disk that was full before the server came, so:
//!
//! - The storage is walked ONCE, when it is connected (or changed for
//!   another folder): everything found is written down and measured.
//!   Nothing is renamed or touched; what people put there with Explorer
//!   stays as it is and is shown under its own name.
//! - After that the server only listens: Windows tells it which folder
//!   changed (`ReadDirectoryChangesW`), and only that one folder is read
//!   again. The totals of the folders above it are corrected by the
//!   difference. A folder new to the index is taken in whole, once.
//! - At a start of the server the folders already known are asked for
//!   their time of change, one question a folder, and only those that
//!   changed while the server was off are read again.
//! - A listing that sees a folder differ from what is written down has it
//!   read again.
//!
//! There is no periodic walk, and nothing is read that did not change.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::Method;
use axum::middleware::Next;
use axum::response::Response;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadDirectoryChangesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY, FILE_NOTIFY_CHANGE_DIR_NAME,
    FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SIZE, FILE_NOTIFY_INFORMATION,
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

use crate::access;
use crate::db::{self, parent_of, IndexRow, TotalRow};
use crate::files::{abs, join_rel, name_of, TEMP_PREFIX};
use crate::state::Shared;

/// Setting that names the storage the index was made for. Empty or another
/// folder: the storage has to be taken in.
const ROOT_SETTING: &str = "index_root";
/// The rules the search keys in the index were written by (see translit.rs).
const KEYS_SETTING: &str = "index_keys";
/// A burst of changes from outside (a copied folder) is handled when it
/// pauses for this long.
const SETTLE: Duration = Duration::from_millis(300);
/// A folder that other programs keep changing is not read again and again:
/// after a few readings in a row the pause before the next one doubles up
/// to `CALM_MAX`.
const CALM_FREE: u32 = 3;
const CALM_FIRST: Duration = Duration::from_secs(1);
const CALM_MAX: Duration = Duration::from_secs(30);
/// Two changes of a folder this close together count as "keeps changing".
const CALM_MEMORY: Duration = Duration::from_secs(10);
/// A folder that is slow to read rests this many times its reading time.
const REST_FACTOR: u32 = 20;
/// After a change made through the server a request may wait a moment for
/// the index to follow, so that the answer shows the change.
const OWN_WINDOW: Duration = Duration::from_secs(3);
/// The note of Windows about a change just made may still be on its way.
const NOTE_DELAY: Duration = Duration::from_millis(60);
/// How long the keeper waits for the listener before it reads a storage
/// that cannot be listened to.
const LISTENER_WAIT: Duration = Duration::from_secs(5);
/// Rows written to the database in one go; between the goes the database
/// is free for the requests of people.
const BATCH: usize = 4000;
/// Room for the notes of Windows about changes, in 4-byte words (256 KB).
const NOTES: usize = 64 * 1024;

/// What one folder holds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Total {
    /// Bytes of all files in the folder and below it.
    pub size: u64,
    /// Number of those files.
    pub files: u64,
    /// The same for the files lying directly in the folder: by these a
    /// listing tells that the folder changed behind the server's back.
    pub own_size: u64,
    pub own_files: u64,
}

#[derive(Default)]
struct Inbox {
    /// Folders to read again.
    dirty: HashSet<String>,
    /// The storage folder may be another one now.
    root: bool,
    /// The keeper is reading the folders it took from here.
    working: bool,
    /// A change was made through the server itself: it is not put off.
    own: bool,
    /// When the last such change was made.
    own_at: Option<Instant>,
}

impl Inbox {
    fn quiet(&self) -> bool {
        self.dirty.is_empty() && !self.root && !self.working
    }
}

#[derive(Default)]
pub struct Index {
    /// Lower-case path inside the storage -> totals; "" is the storage itself.
    totals: RwLock<HashMap<String, Total>>,
    inbox: Mutex<Inbox>,
    /// Wakes the keeper: there is work.
    wake: Condvar,
    /// Wakes the requests that wait for the keeper to finish.
    idle: Condvar,
    /// The open handle the listener waits on, 0 when there is none.
    handle: AtomicIsize,
    /// The storage folder Windows reports the changes of right now. The
    /// keeper reads a storage only when it is listened to already, so that
    /// nothing can change unnoticed between the reading and the listening.
    watching: Mutex<Option<std::path::PathBuf>>,
    /// The storage is being taken in: the index is not complete yet.
    building: AtomicBool,
}

impl Index {
    fn inbox(&self) -> std::sync::MutexGuard<'_, Inbox> {
        self.inbox.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn total(&self, path: &str) -> Option<Total> {
        self.totals.read().unwrap_or_else(|e| e.into_inner()).get(&path.to_lowercase()).copied()
    }

    fn watched(&self) -> Option<std::path::PathBuf> {
        self.watching.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn watch(&self, root: Option<&Path>) {
        *self.watching.lock().unwrap_or_else(|e| e.into_inner()) = root.map(Path::to_path_buf);
    }

    /// True while the storage is taken in for the first time.
    pub fn building(&self) -> bool {
        self.building.load(Ordering::Relaxed)
    }

    /// This folder changed: read it again soon.
    pub fn mark(&self, folder: &str) {
        self.inbox().dirty.insert(folder.to_string());
        self.wake.notify_all();
    }

    /// A change is being made through the server itself.
    fn own(&self) {
        let mut inbox = self.inbox();
        inbox.own = true;
        inbox.own_at = Some(Instant::now());
    }

    /// Right after a change made through the server: waits, `longest` at
    /// most, until the index has followed it. Changes made by other
    /// programs never make a request wait.
    pub fn settle(&self, longest: Duration) {
        if self.building() {
            return;
        }
        let since = match self.inbox().own_at {
            Some(at) if at.elapsed() < OWN_WINDOW => at.elapsed(),
            _ => return,
        };
        std::thread::sleep(NOTE_DELAY.saturating_sub(since));
        let _ = self.idle.wait_timeout_while(self.inbox(), longest, |inbox| !inbox.quiet());
    }

    /// A listing tells what lies directly in a folder. When that is not
    /// what is written down, the folder changed behind the server's back.
    pub fn seen(&self, folder: &str, own_size: u64, own_files: u64, all_counted: bool) {
        if self.building() {
            return;
        }
        let known = self.total(folder);
        if !all_counted || known.is_none_or(|t| t.own_size != own_size || t.own_files != own_files) {
            self.mark(folder);
        }
    }

    /// The storage folder was set or changed.
    fn reroot(&self) {
        self.inbox().root = true;
        self.wake.notify_all();
        let handle = self.handle.load(Ordering::SeqCst);
        if handle != 0 {
            // The listener wakes up and opens the new folder.
            unsafe { CancelIoEx(handle as HANDLE, std::ptr::null()) };
        }
    }

    /// One note of Windows: something happened to this path.
    fn noted(&self, path: &str, own: Option<&str>) {
        if name_of(path).starts_with(TEMP_PREFIX) {
            return; // an upload in progress; its end comes as a rename
        }
        if own.is_some_and(|own| path.to_lowercase().starts_with(own)) {
            return; // the server's own database and log, when they lie inside the storage
        }
        self.mark(parent_of(path));
    }

    /// Puts the new totals of a folder in, with the folders found below it
    /// and without the ones that are gone (lower case), and corrects every
    /// folder above by the difference. Returns the rows that changed.
    fn apply(&self, key: &str, fresh: Total, below: HashMap<String, Total>, gone: &[String]) -> Vec<TotalRow> {
        let mut map = self.totals.write().unwrap_or_else(|e| e.into_inner());
        if !gone.is_empty() {
            map.retain(|path, _| {
                !gone.iter().any(|g| path == g || path.strip_prefix(g.as_str()).is_some_and(|rest| rest.starts_with('/')))
            });
        }
        let mut changed: Vec<String> = below.keys().cloned().collect();
        map.extend(below);
        let before = map.insert(key.to_string(), fresh);
        if before != Some(fresh) {
            changed.push(key.to_string());
        }
        let before = before.unwrap_or_default();
        let size = fresh.size as i128 - before.size as i128;
        let files = fresh.files as i128 - before.files as i128;
        if size != 0 || files != 0 {
            let mut at = key;
            while !at.is_empty() {
                at = parent_of(at);
                if let Some(total) = map.get_mut(at) {
                    total.size = (total.size as i128 + size).max(0) as u64;
                    total.files = (total.files as i128 + files).max(0) as u64;
                    changed.push(at.to_string());
                }
            }
        }
        changed.iter().filter_map(|path| map.get(path).map(|t| (path.clone(), t.size, t.files, t.own_size, t.own_files))).collect()
    }
}

/// One item of a folder as the disk shows it.
struct Item {
    name: String,
    dir: bool,
    size: u64,
    mtime: i64,
}

fn secs(md: &std::fs::Metadata) -> i64 {
    md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64)
}

/// What lies in a folder: hidden and system items and unfinished uploads
/// are left out, as in the listings, and so are links and junctions (they
/// are not followed). `None`: the folder cannot be read.
fn list(dir: &Path) -> Option<Vec<Item>> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;

    let reader = std::fs::read_dir(dir).ok()?;
    let mut items = Vec::new();
    for entry in reader.flatten() {
        let Ok(name) = entry.file_name().into_string() else { continue };
        let Ok(md) = entry.metadata() else { continue };
        if name.starts_with(TEMP_PREFIX) || md.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) != 0 {
            continue;
        }
        if !md.is_dir() && !md.is_file() {
            continue;
        }
        items.push(Item { name, dir: md.is_dir(), size: if md.is_dir() { 0 } else { md.len() }, mtime: secs(&md) });
    }
    Some(items)
}

/// Rows on their way to the database, written in batches.
struct Sink<'a> {
    state: &'a Shared,
    rows: Vec<IndexRow>,
    /// Long work gives way to everything else on the computer: from the
    /// first full batch on. A small storage is read at once instead, since
    /// on a busy disk the low priority makes even an empty one take long.
    gentle: bool,
}

impl Sink<'_> {
    fn push(&mut self, row: IndexRow) {
        self.rows.push(row);
        if self.rows.len() >= BATCH {
            if self.gentle {
                self.gentle = false;
                background(true);
            }
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        if let Err(e) = db::index_put(&mut self.state.db(), &self.rows) {
            crate::log_warn!("index: could not be written: {e}");
        }
        self.rows.clear();
    }
}

/// Takes in everything below a folder: writes every item down and counts
/// every folder. Returns the totals of the folder itself.
fn walk(dir: &Path, rel: &str, sink: &mut Sink, totals: &mut HashMap<String, Total>) -> Total {
    let mut total = Total::default();
    for item in list(dir).unwrap_or_default() {
        let path = join_rel(rel, &item.name);
        sink.push(IndexRow { path: path.clone(), dir: item.dir, size: item.size, mtime: item.mtime });
        if item.dir {
            let below = walk(&dir.join(&item.name), &path, sink, totals);
            total.size += below.size;
            total.files += below.files;
        } else {
            total.size += item.size;
            total.files += 1;
            total.own_size += item.size;
            total.own_files += 1;
        }
    }
    totals.insert(rel.to_lowercase(), total);
    total
}

/// Lets long work give way to everything else on the computer: in this
/// mode Windows lowers the priority of the thread's disk reads too.
fn background(on: bool) {
    unsafe { SetThreadPriority(GetCurrentThread(), if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END }) };
}

/// The one heavy pass: the whole storage is written down and measured.
fn take_in(state: &Shared, root: &Path, root_key: &str) {
    let index = &state.index;
    index.building.store(true, Ordering::Relaxed);
    let started = Instant::now();
    crate::log_info!("index: taking in the storage {}", root.display());
    {
        let conn = state.db();
        // Until the end the storage counts as not taken in: a walk that was
        // cut short starts again with the next start of the server.
        let _ = db::set_setting(&conn, ROOT_SETTING, "");
        if let Err(e) = db::index_clear(&conn) {
            crate::log_warn!("index: the old one could not be cleared: {e}");
        }
    }
    index.totals.write().unwrap_or_else(|e| e.into_inner()).clear();
    let mut totals = HashMap::new();
    let mut sink = Sink { state, rows: Vec::new(), gentle: true };
    let all = walk(root, "", &mut sink, &mut totals);
    sink.flush();
    let rows: Vec<TotalRow> = totals.iter().map(|(path, t)| (path.clone(), t.size, t.files, t.own_size, t.own_files)).collect();
    let folders = totals.len().saturating_sub(1);
    *index.totals.write().unwrap_or_else(|e| e.into_inner()) = totals;
    for chunk in rows.chunks(BATCH) {
        if let Err(e) = db::totals_put(&mut state.db(), chunk) {
            crate::log_warn!("index: the totals could not be written: {e}");
        }
    }
    let _ = db::set_setting(&state.db(), ROOT_SETTING, root_key);
    background(false);
    index.building.store(false, Ordering::Relaxed);
    crate::log_info!(
        "index: the storage is taken in: {} files in {} folders, {} MB, {:.1} s",
        all.files,
        folders,
        all.size / (1024 * 1024),
        started.elapsed().as_secs_f32()
    );
}

/// After a start of the server: asks every known folder for its time of
/// change (one question a folder, the files are not looked at) and has the
/// ones that changed while the server was off read again.
fn catch_up(state: &Shared, root: &Path) {
    let folders = match db::index_folders(&state.db()) {
        Ok(folders) => folders,
        Err(e) => {
            crate::log_warn!("index: the known folders could not be read: {e}");
            return;
        }
    };
    background(true);
    let started = Instant::now();
    let mut changed = 1usize;
    state.index.mark("");
    for (path, mtime) in &folders {
        let now = std::fs::metadata(abs(root, path)).ok().filter(|md| md.is_dir()).map(|md| secs(&md));
        if now != Some(*mtime) {
            state.index.mark(path);
            changed += 1;
        }
    }
    background(false);
    crate::log_info!(
        "index: {} folders asked in {:.1} s, {} to read again",
        folders.len() + 1,
        started.elapsed().as_secs_f32(),
        changed
    );
}

/// Reads one folder again and puts the index right: its items, its totals
/// and, by the difference, the totals of the folders above. Folders to read
/// because of what was found are put into `again`.
fn refresh(state: &Shared, root: &Path, folder: &str, again: &mut Vec<String>) {
    let Ok(folder) = access::real_rel(root, folder) else { return };
    let index = &state.index;
    let own_row = if folder.is_empty() { None } else { db::index_get(&state.db(), &folder).ok().flatten() };
    let Some(items) = list(&abs(root, &folder)) else {
        // Gone: the folder above notices and drops it with all it held.
        if !folder.is_empty() {
            again.push(parent_of(&folder).to_string());
        }
        return;
    };
    if !folder.is_empty() && own_row.as_ref().is_none_or(|row| !row.dir) {
        // Not written down yet: the folder above takes it in whole.
        again.push(parent_of(&folder).to_string());
        return;
    }

    let known: HashMap<String, IndexRow> = match db::index_children(&state.db(), &folder) {
        Ok(rows) => rows.into_iter().map(|row| (row.path.clone(), row)).collect(),
        Err(e) => {
            crate::log_warn!("index: {folder}: could not be read from the database: {e}");
            return;
        }
    };
    let now_dirs: HashSet<String> = items.iter().filter(|item| item.dir).map(|item| join_rel(&folder, &item.name)).collect();
    let present: HashSet<String> = items.iter().map(|item| join_rel(&folder, &item.name)).collect();
    // What is not there any more goes first, with everything it held.
    let mut gone = Vec::new();
    for row in known.values() {
        if !present.contains(&row.path) || (row.dir && !now_dirs.contains(&row.path)) {
            if let Err(e) = db::index_drop(&state.db(), &row.path) {
                crate::log_warn!("index: {}: could not be dropped: {e}", row.path);
            }
            if row.dir {
                gone.push(row.path.to_lowercase());
            }
        }
    }

    // A big folder that was copied in is taken in as gently as a storage.
    let mut sink = Sink { state, rows: Vec::new(), gentle: true };
    let mut below = HashMap::new();
    let mut total = Total::default();
    for item in &items {
        let path = join_rel(&folder, &item.name);
        let row = IndexRow { path: path.clone(), dir: item.dir, size: item.size, mtime: item.mtime };
        let before = known.get(&path);
        if before != Some(&row) {
            sink.push(row);
        }
        if item.dir {
            let counted = if before.is_some_and(|b| b.dir) { index.total(&path) } else { None };
            // A folder new to the index is taken in whole, once.
            let inside = counted.unwrap_or_else(|| walk(&abs(root, &path), &path, &mut sink, &mut below));
            total.size += inside.size;
            total.files += inside.files;
        } else {
            total.size += item.size;
            total.files += 1;
            total.own_size += item.size;
            total.own_files += 1;
        }
    }
    // The folder's own time of change, for the question at the next start.
    if let Some(mut row) = own_row {
        let now = std::fs::metadata(abs(root, &folder)).map(|md| secs(&md)).unwrap_or(row.mtime);
        if now != row.mtime {
            row.mtime = now;
            sink.push(row);
        }
    }
    sink.flush();
    if !sink.gentle {
        background(false);
    }

    let rows = index.apply(&folder.to_lowercase(), total, below, &gone);
    if rows.is_empty() && gone.is_empty() {
        return;
    }
    let mut conn = state.db();
    if let Err(e) = db::totals_drop(&conn, &gone).and_then(|()| db::totals_put(&mut conn, &rows)) {
        crate::log_warn!("index: the totals could not be written: {e}");
    }
}

/// Where the server keeps its own files, as a lower-case path prefix inside
/// the storage; `None` when they lie outside it. Their changes are the
/// index's own writing and must not call for more of it.
fn own_files(root: &Path) -> Option<String> {
    let flat = |path: &Path| path.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
    let exe = std::env::current_exe().ok()?;
    let dir = flat(exe.parent()?);
    let root = flat(root);
    let inside = dir.strip_prefix(&root)?;
    if !inside.is_empty() && !inside.starts_with('/') {
        return None;
    }
    let inside = inside.trim_start_matches('/');
    Some(if inside.is_empty() { "fserver.".to_string() } else { format!("{inside}/fserver.") })
}

/// Listens to Windows: which folders of the storage changed.
fn listen(state: Shared) {
    use std::os::windows::ffi::OsStrExt;
    const WATCHED: u32 =
        FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;

    let index = &state.index;
    let mut notes = vec![0u32; NOTES];
    let mut told = false;
    // Signalled by Windows when there are notes to read.
    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    loop {
        // Before the first-run setup there is no storage folder yet.
        // Asked often, so that the storage is listened to (and then read)
        // right after the setup.
        let Ok(root) = state.root() else {
            std::thread::sleep(Duration::from_millis(250));
            continue;
        };
        let wide: Vec<u16> = root.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                FILE_LIST_DIRECTORY,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            if !told {
                crate::log_warn!("index: changes in {} cannot be listened to; folders are checked when they are opened", root.display());
                told = true;
            }
            std::thread::sleep(Duration::from_secs(30));
            continue;
        }
        told = false;
        let own = own_files(&root);
        index.handle.store(handle as isize, Ordering::SeqCst);
        loop {
            // The storage folder may have been changed just before the
            // handle was published.
            if state.root().ok().as_deref() != Some(root.as_path()) {
                break;
            }
            // The request is handed to Windows first and waited for after:
            // from the moment it is handed over, every change is noted,
            // also between two requests.
            let mut waiting: OVERLAPPED = unsafe { std::mem::zeroed() };
            waiting.hEvent = event;
            let asked = unsafe {
                ReadDirectoryChangesW(handle, notes.as_mut_ptr().cast(), (NOTES * 4) as u32, 1, WATCHED, std::ptr::null_mut(), &mut waiting, None)
            };
            if asked == 0 {
                break;
            }
            if index.watched().as_deref() != Some(root.as_path()) {
                index.watch(Some(&root));
            }
            let mut got = 0u32;
            let ok = unsafe { GetOverlappedResult(handle, &waiting, &mut got, 1) };
            // Cancelled for another storage folder, or the folder is gone.
            if ok == 0 {
                break;
            }
            if got == 0 {
                // More happened than fits into the notes. Nothing is walked
                // for that: such folders are put right when they are opened
                // or at the next start.
                crate::log_warn!("index: too many changes at once, some folders are put right when they are opened");
                continue;
            }
            let bytes = notes.as_ptr().cast::<u8>();
            let mut at = 0usize;
            loop {
                let (next, path) = unsafe {
                    let note = bytes.add(at).cast::<FILE_NOTIFY_INFORMATION>();
                    let length = (*note).FileNameLength as usize / 2;
                    let name = std::slice::from_raw_parts(std::ptr::addr_of!((*note).FileName).cast::<u16>(), length);
                    ((*note).NextEntryOffset as usize, String::from_utf16_lossy(name).replace('\\', "/"))
                };
                index.noted(&path, own.as_deref());
                if next == 0 {
                    break;
                }
                at += next;
            }
        }
        index.watch(None);
        index.handle.store(0, Ordering::SeqCst);
        unsafe { CloseHandle(handle) };
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Keeps the index: takes the storage in when it is new, then reads again
/// the folders that changed.
/// After an update that changed how names are compared, the search keys
/// of everything in the index are written anew. The names are taken from
/// the index itself: the disk is not touched.
fn rekey(state: &Shared) {
    let rules = crate::translit::KEY_RULES;
    if db::get_setting(&state.db(), KEYS_SETTING).ok().flatten().as_deref() == Some(rules) {
        return;
    }
    let started = Instant::now();
    let mut after = String::new();
    let mut done = 0usize;
    loop {
        // One batch at a time, so that requests get the database in between.
        match db::index_rekey(&mut state.db(), &after, BATCH) {
            Ok(Some(last)) => {
                done += BATCH;
                after = last;
            }
            Ok(None) => break,
            Err(e) => {
                crate::log_warn!("index: the search keys could not be written: {e}");
                return;
            }
        }
    }
    if let Err(e) = db::set_setting(&state.db(), KEYS_SETTING, rules) {
        crate::log_warn!("index: the search keys could not be written: {e}");
    } else if done > 0 {
        crate::log_info!("index: the search keys are written anew in {:.1} s", started.elapsed().as_secs_f64());
    }
}

fn keep(state: Shared) {
    rekey(&state);
    let index = &state.index;
    // Folder -> when it was read last and how long to leave it alone now.
    // The third value: how many times in a row it was read lately.
    let mut calm: HashMap<String, (Instant, Duration, u32)> = HashMap::new();
    // Folders put off because they keep changing.
    let mut later: HashSet<String> = HashSet::new();
    let mut caught_up = false;
    let mut waiting = false;
    loop {
        if waiting {
            let wait = if later.is_empty() { Duration::from_secs(3600) } else { CALM_FIRST };
            let _ = index.wake.wait_timeout_while(index.inbox(), wait, |inbox| inbox.dirty.is_empty() && !inbox.root);
            // Let a burst of changes from outside end; a change made
            // through the server is followed at once.
            let burst = Instant::now();
            while burst.elapsed() < SETTLE && !index.inbox().own {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // Before the first-run setup there is no storage folder yet; a
        // disk that is away (unplugged) keeps what is known about it.
        let root = match state.root() {
            Ok(root) if root.is_dir() => root,
            _ => {
                waiting = false;
                std::thread::sleep(Duration::from_secs(2));
                continue;
            }
        };
        waiting = true;
        // First the listening, then the reading.
        let asked = Instant::now();
        while index.watched().as_deref() != Some(root.as_path()) && asked.elapsed() < LISTENER_WAIT {
            std::thread::sleep(Duration::from_millis(20));
        }
        let (dirty, own) = {
            let mut inbox = index.inbox();
            inbox.root = false;
            inbox.working = true;
            (std::mem::take(&mut inbox.dirty), std::mem::take(&mut inbox.own))
        };
        let root_key = root.to_string_lossy().replace('\\', "/").trim_end_matches('/').to_lowercase();
        let taken = db::get_setting(&state.db(), ROOT_SETTING).ok().flatten();
        if taken.as_deref() != Some(root_key.as_str()) {
            take_in(&state, &root, &root_key);
            calm.clear();
            later.clear();
            caught_up = true;
        } else if !caught_up {
            caught_up = true;
            for folder in dirty {
                index.mark(&folder);
            }
            catch_up(&state, &root);
        } else {
            // Folders above first: a new folder is taken in whole from above.
            let mut queue: Vec<String> = dirty.into_iter().chain(later.drain()).collect();
            queue.sort_by_key(|path| (if path.is_empty() { 0 } else { path.matches('/').count() + 1 }, path.clone()));
            let mut done: HashSet<String> = HashSet::new();
            let mut at = 0;
            while at < queue.len() {
                let folder = queue[at].clone();
                at += 1;
                let key = folder.to_lowercase();
                if done.contains(&key) {
                    continue;
                }
                if !own && calm.get(&key).is_some_and(|(read, pause, _)| read.elapsed() < *pause) {
                    later.insert(folder);
                    continue;
                }
                done.insert(key.clone());
                let started = Instant::now();
                let mut again = Vec::new();
                refresh(&state, &root, &folder, &mut again);
                queue.extend(again);
                if own {
                    continue;
                }
                let (pause, row) = match calm.get(&key) {
                    Some((read, pause, row)) if read.elapsed() < CALM_MEMORY.max(*pause * 2) => {
                        (if *row >= CALM_FREE { (*pause * 2).clamp(CALM_FIRST, CALM_MAX) } else { Duration::ZERO }, row + 1)
                    }
                    _ => (Duration::ZERO, 1),
                };
                calm.insert(key, (Instant::now(), pause.max(started.elapsed() * REST_FACTOR).min(CALM_MAX), row));
            }
            calm.retain(|_, (read, pause, _)| read.elapsed() < CALM_MEMORY.max(*pause * 2));
        }
        index.inbox().working = false;
        index.idle.notify_all();
    }
}

/// Loads the totals kept in the database and starts the two workers.
pub fn start(state: Shared) {
    match db::totals_load(&state.db()) {
        Ok(rows) => {
            let mut map = state.index.totals.write().unwrap_or_else(|e| e.into_inner());
            for (path, size, files, own_size, own_files) in rows {
                map.insert(path, Total { size, files, own_size, own_files });
            }
        }
        Err(e) => crate::log_warn!("index: the kept totals could not be read: {e}"),
    }
    for (name, job) in [("index-listen", listen as fn(Shared)), ("index-keep", keep as fn(Shared))] {
        let state = state.clone();
        if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(move || job(state)) {
            crate::log_warn!("index: {name} did not start: {e}");
        }
    }
}

/// Requests that change what the storage holds.
const CHANGING: [&str; 7] =
    ["/api/upload", "/api/mkdir", "/api/rename", "/api/move", "/api/delete", "/api/agent/upload", "/api/agent/mkdir"];
/// Requests that set the storage folder or may change it.
const ROOT_SETTERS: [&str; 2] = ["/api/setup", "/api/admin/settings"];

/// Tells the index about the requests that concern it: a change made
/// through the server is followed at once, and after a request that may
/// have set another storage folder the index looks at it again.
pub async fn watch(State(state): State<Shared>, request: Request, next: Next) -> Response {
    let reading = request.method() == Method::GET;
    let changing = !reading && CHANGING.contains(&request.uri().path());
    let root_setter = !reading && ROOT_SETTERS.contains(&request.uri().path());
    let before = if root_setter { state.root().ok() } else { None };
    let response = next.run(request).await;
    // A refused request may still have changed something (a batch that
    // stopped halfway), so the answer does not matter.
    if changing {
        state.index.own();
    }
    if root_setter && state.root().ok() != before {
        state.index.reroot();
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_above_follow_by_the_difference() {
        let index = Index::default();
        let t = |size, files, own_size, own_files| Total { size, files, own_size, own_files };
        {
            let mut map = index.totals.write().unwrap();
            map.insert(String::new(), t(1325, 4, 5, 1));
            map.insert("music".into(), t(1320, 3, 1000, 1));
            map.insert("music/rock".into(), t(320, 2, 300, 1));
            map.insert("music/rock/live".into(), t(20, 1, 20, 1));
            map.insert("musical".into(), t(0, 0, 0, 0));
        }
        // Nothing changed: nothing to write.
        assert!(index.apply("music/rock", t(320, 2, 300, 1), HashMap::new(), &[]).is_empty());
        // A file of 80 bytes was added to Music/Rock.
        let rows = index.apply("music/rock", t(400, 3, 380, 2), HashMap::new(), &[]);
        assert_eq!(rows.len(), 3);
        assert_eq!(index.total("Music/Rock"), Some(t(400, 3, 380, 2)));
        assert_eq!(index.total("Music"), Some(t(1400, 4, 1000, 1)));
        assert_eq!(index.total(""), Some(t(1405, 5, 5, 1)));
        // Music/Rock/Live was deleted, and a folder New with one file of 7 bytes came.
        let below = HashMap::from([("music/rock/new".to_string(), t(7, 1, 7, 1))]);
        index.apply("music/rock", t(387, 3, 380, 2), below, &["music/rock/live".to_string()]);
        assert_eq!(index.total("music/rock/live"), None);
        assert_eq!(index.total("music/rock/new"), Some(t(7, 1, 7, 1)));
        assert_eq!(index.total("music"), Some(t(1387, 4, 1000, 1)));
        assert_eq!(index.total(""), Some(t(1392, 5, 5, 1)));
        // A folder whose name only starts the same is not taken for a part of it.
        index.apply("", t(5, 1, 5, 1), HashMap::new(), &["music".to_string()]);
        assert_eq!(index.total("musical"), Some(t(0, 0, 0, 0)));
        assert_eq!(index.total("music"), None);
        assert_eq!(index.total("music/rock/new"), None);
        assert_eq!(index.total(""), Some(t(5, 1, 5, 1)));
    }

    #[test]
    fn the_notes_about_the_servers_own_files_are_passed_over() {
        let index = Index::default();
        index.noted("Music/Rock/song.mp3", Some("dist/fserver."));
        index.noted("dist/fserver.db-wal", Some("dist/fserver."));
        index.noted(&format!("Docs/{TEMP_PREFIX}abc.part"), None);
        index.noted("top.txt", None);
        assert_eq!(index.inbox().dirty, HashSet::from(["Music/Rock".to_string(), String::new()]));
    }

    #[test]
    fn a_folder_holds_what_lies_below_it() {
        let dir = std::env::temp_dir().join(format!("fserver-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Music/Rock")).unwrap();
        std::fs::create_dir_all(dir.join("Empty")).unwrap();
        std::fs::write(dir.join("top.txt"), b"12345").unwrap();
        std::fs::write(dir.join("Music/a.mp3"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("Music/Rock/b.mp3"), vec![0u8; 300]).unwrap();
        // An unfinished upload is not a file yet.
        std::fs::write(dir.join(format!("Music/{TEMP_PREFIX}x.part")), vec![0u8; 9999]).unwrap();
        let items = list(&dir).unwrap();
        let inside = list(&dir.join("Music")).unwrap();
        let _ = std::fs::remove_dir_all(&dir);

        let mut names: Vec<(&str, bool, u64)> = items.iter().map(|i| (i.name.as_str(), i.dir, i.size)).collect();
        names.sort();
        assert_eq!(names, vec![("Empty", true, 0), ("Music", true, 0), ("top.txt", false, 5)]);
        let mut names: Vec<(&str, bool, u64)> = inside.iter().map(|i| (i.name.as_str(), i.dir, i.size)).collect();
        names.sort();
        assert_eq!(names, vec![("Rock", true, 0), ("a.mp3", false, 1000)]);
    }
}
