//! Private folders and the true spelling of paths.
//!
//! A folder can be marked private. Then only the person who marked it and
//! the administrator see it and can do anything with it or with what is
//! inside; a folder made private by the administrator is for the
//! administrator alone. For everybody else it does not exist: every request
//! that names a path goes through `resolve`, which answers "not found".
//!
//! Windows opens `backups`, `BACKUPS` and the short alias `BACKUP~1` as the
//! same folder `Backups`. A check that compares text would be walked around
//! by any of these, so a path is first brought to its true spelling on disk
//! (`real_rel`) and only then compared.

use std::path::Path;

use crate::auth::Principal;
use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::files::{abs, valid_name};
use crate::state::AppState;

/// Longest name of a folder on disk. People can type a longer name: they
/// keep seeing it, the disk gets the first part.
pub const LATIN_NAME_MAX: usize = 64;

/// The path as it is spelled on disk: every existing component with its
/// true letter case and long name. Components that do not exist yet (the
/// name of a new folder or upload) are kept as given.
pub fn real_rel(root: &Path, rel: &str) -> ApiResult<String> {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Ok(String::new());
    }
    if let Some(real) = by_canonical_path(root, &parts) {
        return Ok(real);
    }
    by_listing(root, &parts)
}

/// Fast way: ask Windows for the final path of the longest existing prefix.
/// Gives nothing when a link inside the storage leads out of it.
fn by_canonical_path(root: &Path, parts: &[&str]) -> Option<String> {
    let real_root = std::fs::canonicalize(root).ok()?;
    for existing in (1..=parts.len()).rev() {
        let Ok(full) = std::fs::canonicalize(abs(root, &parts[..existing].join("/"))) else {
            continue;
        };
        let inside = full.strip_prefix(&real_root).ok()?;
        let mut real: Vec<String> = Vec::new();
        for component in inside.components() {
            real.push(component.as_os_str().to_str()?.to_string());
        }
        if real.len() != existing {
            return None;
        }
        real.extend(parts[existing..].iter().map(|p| p.to_string()));
        return Some(real.join("/"));
    }
    // Nothing of the path exists yet.
    Some(parts.join("/"))
}

/// Slow way, component by component: the true name is the directory entry
/// that matches without regard to letter case. A component that opens but
/// is not listed under that name is an alias (a short 8.3 name): refused.
fn by_listing(root: &Path, parts: &[&str]) -> ApiResult<String> {
    let mut dir = root.to_path_buf();
    let mut real: Vec<String> = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let wanted = part.to_lowercase();
        let found = std::fs::read_dir(&dir)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .find(|name| name.to_lowercase() == wanted);
        match found {
            Some(name) => {
                dir.push(&name);
                real.push(name);
            }
            None if dir.join(part).exists() => return Err(ApiError::not_found()),
            None => {
                real.extend(parts[index..].iter().map(|p| p.to_string()));
                break;
            }
        }
    }
    Ok(real.join("/"))
}

/// Folders marked private, with who marked them.
pub struct Privacy {
    /// Lower-case path and the owner (`admin` or `u<id>`).
    folders: Vec<(String, String)>,
}

impl Privacy {
    pub fn load(state: &AppState) -> ApiResult<Privacy> {
        let folders = db::private_folders(&state.db())?
            .into_iter()
            .map(|(path, owner)| (path.to_lowercase(), owner))
            .collect();
        Ok(Privacy { folders })
    }

    fn allowed(owner: &str, user: &Principal) -> bool {
        user.is_admin || owner == user.who()
    }

    /// The path is a private folder of somebody else, or lies inside one.
    pub fn hides(&self, real: &str, user: &Principal) -> bool {
        let lower = real.to_lowercase();
        self.folders.iter().any(|(path, owner)| {
            !Self::allowed(owner, user) && (lower == *path || lower.starts_with(&format!("{path}/")))
        })
    }

    /// The path lies inside a private folder (of anybody) or is one.
    pub fn covers(&self, real: &str) -> bool {
        let lower = real.to_lowercase();
        self.folders.iter().any(|(path, _)| lower == *path || lower.starts_with(&format!("{path}/")))
    }

    /// Private folders of other people below the path (lower case), each
    /// counted once: a private folder inside another one is left out.
    pub fn foreign_below(&self, real: &str, user: &Principal) -> Vec<&str> {
        let prefix = format!("{}/", real.to_lowercase());
        let foreign: Vec<&str> = self
            .folders
            .iter()
            .filter(|(path, owner)| !Self::allowed(owner, user) && (real.is_empty() || path.starts_with(&prefix)))
            .map(|(path, _)| path.as_str())
            .collect();
        foreign.iter().filter(|path| !foreign.iter().any(|other| path.starts_with(&format!("{other}/")))).copied().collect()
    }

    /// Somewhere below the path there is a private folder of somebody else.
    /// Such a folder must not be deleted, moved or renamed with its parent.
    pub fn holds_foreign(&self, real: &str, user: &Principal) -> bool {
        let prefix = format!("{}/", real.to_lowercase());
        self.folders.iter().any(|(path, owner)| !Self::allowed(owner, user) && path.starts_with(&prefix))
    }
}

/// The true spelling of a path for this person, or "not found" when the
/// path is hidden from them by a private folder.
pub fn resolve(state: &AppState, user: &Principal, rel: &str) -> ApiResult<String> {
    let real = real_rel(&state.root()?, rel)?;
    if Privacy::load(state)?.hides(&real, user) {
        return Err(ApiError::not_found());
    }
    Ok(real)
}

/// Like `resolve`, for an item that is going to be deleted, moved or
/// renamed: refused when a private folder of somebody else is inside.
pub fn resolve_for_change(state: &AppState, user: &Principal, rel: &str) -> ApiResult<String> {
    let real = real_rel(&state.root()?, rel)?;
    let privacy = Privacy::load(state)?;
    if privacy.hides(&real, user) {
        return Err(ApiError::not_found());
    }
    if privacy.holds_foreign(&real, user) {
        return Err(ApiError::new(axum::http::StatusCode::FORBIDDEN, "has_private"));
    }
    Ok(real)
}

/// The name a folder gets on disk: the typed name in Latin letters.
///
/// People name folders in their own language and keep seeing that name on
/// the page (it is stored next to the folder), while the disk gets a name
/// that every program, archive and file system handles: "Привет, мир"
/// becomes "Privet, mir". A name that is plain ASCII stays as typed.
pub fn latin_name(typed: &str) -> String {
    let typed = typed.trim();
    if typed.is_ascii() && typed.chars().count() <= LATIN_NAME_MAX && valid_name(typed) {
        return typed.to_string();
    }
    let name = to_latin(typed, LATIN_NAME_MAX);
    if valid_name(&name) {
        name
    } else {
        "folder".to_string()
    }
}

/// The name a file gets on disk. A plain ASCII name stays as it is, however
/// long; any other name is written in Latin letters, at most
/// `LATIN_NAME_MAX` characters, with the extension kept: "Отчёт за май.docx"
/// becomes "Otchiot za mai.docx". People keep seeing the original name.
pub fn latin_file_name(original: &str) -> String {
    let original = original.trim();
    if original.is_ascii() && valid_name(original) {
        return original.to_string();
    }
    let (stem, ext) = match original.rfind('.') {
        Some(at) if at > 0 => (&original[..at], &original[at + 1..]),
        _ => (original, ""),
    };
    let ext: String = to_latin(ext, 16).chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let ext = if ext.is_empty() { String::new() } else { format!(".{ext}") };
    let stem = to_latin(stem, LATIN_NAME_MAX - ext.len());
    let name = format!("{stem}{ext}");
    if !stem.is_empty() && valid_name(&name) {
        name
    } else {
        format!("file{ext}")
    }
}

/// Text in Latin letters that can be a part of a Windows file name: no
/// characters Windows refuses, single spaces, no dot or space at the end.
fn to_latin(text: &str, max: usize) -> String {
    let mut name = String::new();
    let mut space = false;
    for c in deunicode::deunicode_with_tofu(text, "").chars() {
        let c = match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_ascii_control() => ' ',
            c => c,
        };
        if c == ' ' {
            space = !name.is_empty();
            continue;
        }
        if space {
            name.push(' ');
            space = false;
        }
        name.push(c);
    }
    let mut name: String = name.chars().take(max).collect();
    while name.ends_with(['.', ' ']) {
        name.pop();
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(id: Option<i64>) -> Principal {
        Principal { session_id: 1, user_id: id, name: "x".into(), is_admin: id.is_none(), perms: 63 }
    }

    #[test]
    fn latin_names() {
        assert_eq!(latin_name("Photos 2026"), "Photos 2026");
        assert_eq!(latin_name("Привет, мир"), "Privet, mir");
        assert_eq!(latin_name("  Отчёты за май.  "), "Otchioty za mai");
        assert!(latin_name("你好，世界").is_ascii());
        assert!(valid_name(&latin_name("你好，世界")));
        assert!(valid_name(&latin_name("Fotos año 2026: «verano»")));
        assert_eq!(latin_name("😀"), latin_name("😀"));
        assert!(valid_name(&latin_name("…")));
        // Never longer than the limit, never a name Windows refuses.
        assert_eq!(latin_name(&"я".repeat(1000)).len(), LATIN_NAME_MAX);
        assert_eq!(latin_name(&"a".repeat(1000)).len(), LATIN_NAME_MAX);
        assert_eq!(latin_name("docs/2026: plan?"), "docs-2026- plan-");
        assert_eq!(latin_name("CON"), "folder");
    }

    #[test]
    fn latin_file_names() {
        assert_eq!(latin_file_name("IMG_2041.jpg"), "IMG_2041.jpg");
        assert_eq!(latin_file_name("Отчёт за май.docx"), "Otchiot za mai.docx");
        assert_eq!(latin_file_name("заметки"), "zametki");
        assert_eq!(latin_file_name("фото.JPG"), "foto.JPG");
        assert_eq!(latin_file_name(".тайна"), ".taina");
        // The extension survives a long name; the whole stays within the limit.
        let long = latin_file_name(&format!("{}.mp4", "я".repeat(300)));
        assert!(long.ends_with(".mp4") && long.len() == LATIN_NAME_MAX, "{long}");
        assert_eq!(latin_file_name("😀.png"), "grinning.png");
        assert!(valid_name(&latin_file_name("你好.txt")) && latin_file_name("你好.txt").ends_with(".txt"));
        // A long plain ASCII name is not cut: cameras and programs make such names.
        let ascii = format!("{}.bin", "a".repeat(120));
        assert_eq!(latin_file_name(&ascii), ascii);
    }

    #[test]
    fn privacy_rules() {
        let privacy = Privacy {
            folders: vec![("backups".into(), "admin".into()), ("anna/diary".into(), "u2".into())],
        };
        let admin = person(None);
        let anna = person(Some(2));
        let guest = person(Some(3));
        // The administrator's folder is for the administrator alone.
        assert!(!privacy.hides("Backups/site/a.zip", &admin));
        assert!(privacy.hides("Backups", &anna));
        assert!(privacy.hides("BACKUPS/site/a.zip", &guest));
        assert!(!privacy.hides("Backups2/a.zip", &guest));
        // A person's folder: that person and the administrator.
        assert!(!privacy.hides("Anna/Diary/1.txt", &anna));
        assert!(!privacy.hides("Anna/Diary", &admin));
        assert!(privacy.hides("Anna/Diary/1.txt", &guest));
        assert!(!privacy.hides("Anna", &guest));
        // The parent of somebody else's private folder cannot be removed.
        assert!(privacy.holds_foreign("Anna", &guest));
        assert!(!privacy.holds_foreign("Anna", &anna));
        assert!(!privacy.holds_foreign("Anna", &admin));
        assert!(privacy.covers("anna/diary/x") && !privacy.covers("Anna"));
    }

    #[test]
    fn true_spelling() {
        let root = std::env::temp_dir().join(format!("fserver-access-{}", std::process::id()));
        std::fs::create_dir_all(root.join("PrivateBackups").join("Site")).unwrap();
        std::fs::write(root.join("PrivateBackups").join("Site").join("a.zip"), b"x").unwrap();
        assert_eq!(real_rel(&root, "privatebackups/SITE/A.ZIP").unwrap(), "PrivateBackups/Site/a.zip");
        assert_eq!(real_rel(&root, "privatebackups/new/b.zip").unwrap(), "PrivateBackups/new/b.zip");
        assert_eq!(real_rel(&root, "Nothing/here").unwrap(), "Nothing/here");
        assert_eq!(real_rel(&root, "").unwrap(), "");
        // The short 8.3 alias, where the disk makes them, is the same folder.
        if root.join("PRIVAT~1").exists() {
            assert_eq!(real_rel(&root, "PRIVAT~1/Site/a.zip").unwrap(), "PrivateBackups/Site/a.zip");
        }
        assert_eq!(by_listing(&root, &["privatebackups", "site", "A.zip"]).unwrap(), "PrivateBackups/Site/a.zip");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
