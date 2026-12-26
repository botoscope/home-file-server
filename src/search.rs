//! Search by name over the whole storage.
//!
//! The disk is not walked for a search: every file and folder is written
//! down in the index (see index.rs), which follows the disk by itself, and
//! the search reads the index. A name is matched as people see it: the
//! name on disk, the shown name and the title.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{json, Value};

use crate::db::{self, IndexRow, MetaRow};
use crate::error::{ApiError, ApiResult};
use crate::files::{join_rel, name_of};
use crate::state::AppState;
use crate::types::{self, Kind};

/// The shortest and the longest query, in characters.
pub const QUERY_MIN: usize = 2;
pub const QUERY_MAX: usize = 100;
/// Right after an upload or another change made through the server the
/// search waits this long at most for the index to follow it.
const INDEX_WAIT: Duration = Duration::from_secs(2);

/// One thing that was found.
pub struct Hit {
    /// Full path inside the storage, as on disk.
    pub path: String,
    /// The folder it lies in, as on disk; empty for the top.
    pub folder: String,
    /// Names of the folders on the way, as people see them.
    pub trail: Vec<String>,
    pub name: String,
    pub dir: bool,
    pub size: u64,
    pub mtime: i64,
    pub meta: MetaRow,
    /// Smaller is better; see `rank`.
    rank: u8,
    /// Lower-case shown name, the second sort key.
    key: String,
}

impl Hit {
    /// The entry the page gets: the same fields as in a folder listing,
    /// plus where the item lies.
    pub fn for_page(&self) -> Value {
        let (kind, mime) = if self.dir { (Kind::Folder, "") } else { types::classify(&self.name) };
        json!({
            "name": self.name,
            "path": self.path,
            "folder": self.folder,
            "trail": self.trail,
            "dir": self.dir,
            "size": if self.dir { 0 } else { self.size },
            "mtime": self.mtime,
            "kind": kind.as_str(),
            "mime": mime,
            "title": self.meta.title,
            "label": self.meta.label,
        })
    }
}

pub struct Found {
    /// The best hits, at most as many as were asked for.
    pub hits: Vec<Hit>,
    /// How many items matched in all.
    pub total: usize,
    /// The storage is still being taken in: not everything is known yet.
    pub partial: bool,
}

/// The words of a query in lower case. Every word has to be in the name.
pub fn words(query: &str) -> ApiResult<Vec<String>> {
    let query = query.trim();
    let length = query.chars().count();
    if !(QUERY_MIN..=QUERY_MAX).contains(&length) || query.chars().any(char::is_control) {
        return Err(ApiError::bad("bad_query"));
    }
    Ok(query.to_lowercase().split_whitespace().map(String::from).collect())
}

/// How well a name fits: 0 the whole name is the query, 1 the name starts
/// with it, 2 a word of the name starts with a word of the query, 3 the
/// words are somewhere inside, 4 only the title has them. `None`: no match.
fn rank(words: &[String], disk: &str, shown: &str, title: &str) -> Option<u8> {
    let in_names = |word: &String| disk.contains(word.as_str()) || shown.contains(word.as_str());
    if !words.iter().all(|w| in_names(w) || title.contains(w.as_str())) {
        return None;
    }
    if !words.iter().all(in_names) {
        return Some(4);
    }
    let whole = words.join(" ");
    let stem = |name: &str| name.rsplit_once('.').map_or(name.to_string(), |(stem, _)| stem.to_string());
    if shown == whole || disk == whole || stem(shown) == whole || stem(disk) == whole {
        return Some(0);
    }
    if shown.starts_with(&whole) || disk.starts_with(&whole) {
        return Some(1);
    }
    let starts_a_word = |name: &str, word: &str| {
        name.match_indices(word).any(|(at, _)| name[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
    };
    if words.iter().any(|w| starts_a_word(shown, w) || starts_a_word(disk, w)) {
        return Some(2);
    }
    Some(3)
}

/// Looks through the folder `start` (empty: the whole storage) and
/// everything below it. `hidden` tells which paths this viewer must not
/// see. Runs on a blocking thread.
pub fn run(state: &AppState, start: &str, words: &[String], limit: usize, hidden: &dyn Fn(&str) -> bool) -> ApiResult<Found> {
    state.index.settle(INDEX_WAIT);
    let metas: HashMap<String, MetaRow> = db::all_meta(&state.db())?;
    let inside = |path: &str| start.is_empty() || path.strip_prefix(start).is_some_and(|rest| rest.starts_with('/'));
    // The longest word stands in a name on disk, or in a shown name or a
    // title. The first are found by the index; the others are few (only
    // what people named or described has them) and are looked up one by one.
    let longest = words.iter().max_by_key(|w| w.chars().count()).cloned().unwrap_or_default();
    let has = |text: &str| text.to_lowercase().contains(&longest);
    let named: Vec<&String> =
        metas.iter().filter(|(path, meta)| inside(path) && (meta.label.as_deref().is_some_and(has) || has(&meta.title))).map(|(path, _)| path).collect();

    let mut hits: Vec<Hit> = Vec::new();
    let mut total = 0usize;
    let better = |a: &Hit, b: &Hit| (a.rank, &a.key, &a.path).cmp(&(b.rank, &b.key, &b.path));
    let mut taken: HashSet<String> = HashSet::new();
    let mut take = |row: IndexRow| {
        if !inside(&row.path) || hidden(&row.path) || !taken.insert(row.path.clone()) {
            return;
        }
        let name = name_of(&row.path).to_string();
        let meta = metas.get(&row.path).cloned().unwrap_or_default();
        let shown = meta.label.clone().unwrap_or_else(|| name.clone()).to_lowercase();
        let Some(rank) = rank(words, &name.to_lowercase(), &shown, &meta.title.to_lowercase()) else { return };
        total += 1;
        // The names of the folders on the way, as people see them.
        let folder = db::parent_of(&row.path).to_string();
        let mut trail = Vec::new();
        let mut at = String::new();
        for part in folder.split('/').filter(|p| !p.is_empty()) {
            at = join_rel(&at, part);
            trail.push(metas.get(&at).and_then(|m| m.label.clone()).unwrap_or_else(|| part.to_string()));
        }
        hits.push(Hit { path: row.path, folder, trail, name, dir: row.dir, size: row.size, mtime: row.mtime, meta, rank, key: shown });
        // Only the best are kept on the way: a vague query on a large
        // storage must not pile up everything it touches.
        if hits.len() > limit.saturating_mul(4).max(200) {
            hits.sort_by(better);
            hits.truncate(limit);
        }
    };
    {
        let conn = state.db();
        for path in named {
            // Only what is on disk: the index knows.
            if let Some(row) = db::index_get(&conn, path)? {
                take(row);
            }
        }
        db::index_find(&conn, &longest, start, &mut take)?;
    }
    hits.sort_by(better);
    hits.truncate(limit);
    Ok(Found { hits, total, partial: state.index.building() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(query: &str) -> Vec<String> {
        words(query).unwrap()
    }

    #[test]
    fn a_query_is_two_to_a_hundred_characters() {
        assert!(words("a").is_err());
        assert!(words("  a  ").is_err());
        assert!(words(&"x".repeat(101)).is_err());
        assert!(words("a\u{0}b").is_err());
        assert_eq!(w("  Julia  MP3 "), vec!["julia", "mp3"]);
        assert_eq!(w("Юля"), vec!["юля"]);
    }

    #[test]
    fn names_are_ranked_by_how_well_they_fit() {
        let r = |query: &str, disk: &str, shown: &str, title: &str| rank(&w(query), disk, shown, title);
        assert_eq!(r("julia", "julia.mp3", "julia.mp3", ""), Some(0));
        assert_eq!(r("julia", "julian cope.mp3", "julian cope.mp3", ""), Some(1));
        assert_eq!(r("cope", "julian cope.mp3", "julian cope.mp3", ""), Some(2));
        assert_eq!(r("ulia", "julia.mp3", "julia.mp3", ""), Some(3));
        assert_eq!(r("holiday", "img_0001.jpg", "img_0001.jpg", "holiday in valencia"), Some(4));
        assert_eq!(r("julia", "song.mp3", "song.mp3", ""), None);
        // The shown name counts, not only the Latin one on disk.
        assert_eq!(r("юля", "yulya.mp3", "юля.mp3", ""), Some(0));
        assert_eq!(r("yulya", "yulya.mp3", "юля.mp3", ""), Some(0));
        // Every word has to be there, in any order.
        assert_eq!(r("mp3 cope", "julian cope.mp3", "julian cope.mp3", ""), Some(2));
        assert_eq!(r("cope flac", "julian cope.mp3", "julian cope.mp3", ""), None);
    }
}
