//! Search by name over the whole storage.
//!
//! The disk is not walked for a search: every file and folder is written
//! down in the index (see index.rs), which follows the disk by itself, and
//! the search reads the index. A name is matched as people see it: the
//! name on disk, the shown name and the title.
//!
//! A name also fits when it is the query written in the other alphabet
//! ("smysl" finds "Смысл", "смысл" finds "smysl"), and a query typed with
//! the wrong keyboard layout is read the other way too; see translit.rs.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{json, Value};

use crate::db::{self, IndexRow, MetaRow};
use crate::error::{ApiError, ApiResult};
use crate::files::{join_rel, name_of};
use crate::state::AppState;
use crate::translit;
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
    /// The parts of the shown name that fitted the query, for marking.
    pub marks: Vec<String>,
    /// Smaller is better; see `level`.
    rank: u8,
    /// Lower-case shown name, the second sort key.
    key: String,
    /// Which reading of the query it fitted.
    reading: usize,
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
            "marks": self.marks,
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

/// One word of a query: as typed, and as it sounds (see translit.rs).
struct Word {
    text: String,
    /// Empty when it is too short to tell anything.
    key: String,
    /// The key the word may be the unfinished beginning of.
    tail: Option<String>,
}

fn word(text: &str) -> Word {
    let key = translit::plain(text);
    let key = if key.len() >= translit::KEY_MIN { key } else { String::new() };
    let tail = translit::tail(&key);
    Word { text: text.to_string(), key, tail }
}

/// The query as it may have been meant: as typed first, then as typed
/// with the other keyboard layout switched on.
fn readings(words: &[String]) -> Vec<Vec<Word>> {
    let typed = words.join(" ");
    let mut all = vec![typed.clone()];
    all.extend(translit::layouts(&typed));
    all.iter().map(|query| query.split_whitespace().map(word).collect::<Vec<_>>()).filter(|reading| !reading.is_empty()).collect()
}

/// The names of one item, in lower case and as keys.
struct Names {
    disk: String,
    shown: String,
    title: String,
    disk_key: String,
    shown_key: String,
    title_key: String,
}

impl Names {
    fn of(disk: &str, shown: &str, title: &str) -> Names {
        Names {
            disk: disk.to_lowercase(),
            shown: shown.to_lowercase(),
            title: title.to_lowercase(),
            disk_key: translit::plain(disk),
            shown_key: translit::plain(shown),
            title_key: translit::plain(title),
        }
    }
}

/// How well a name fits: 0 the whole name is the query, 1 the name starts
/// with it, 2 a word of the name starts with a word of the query, 3 the
/// words are somewhere inside, 4 only the title has them. `None`: no match.
fn level(words: &[&str], disk: &str, shown: &str, title: &str) -> Option<u8> {
    let in_names = |word: &&str| disk.contains(*word) || shown.contains(*word);
    if !words.iter().all(|w| in_names(w) || title.contains(*w)) {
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

/// The level of one reading of the query: letter for letter, or by the
/// keys, whichever is better.
fn rank(reading: &[Word], names: &Names) -> Option<u8> {
    let texts: Vec<&str> = reading.iter().map(|w| w.text.as_str()).collect();
    let exact = level(&texts, &names.disk, &names.shown, &names.title);
    let mut keyed = None;
    if reading.iter().all(|w| !w.key.is_empty()) {
        let keys: Vec<&str> = reading.iter().map(|w| w.key.as_str()).collect();
        keyed = level(&keys, &names.disk_key, &names.shown_key, &names.title_key);
        if keyed.is_none() && reading.iter().any(|w| w.tail.is_some()) {
            let tails: Vec<&str> = reading.iter().map(|w| w.tail.as_deref().unwrap_or(&w.key)).collect();
            keyed = level(&tails, &names.disk_key, &names.shown_key, &names.title_key);
        }
    }
    match (exact, keyed) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The best level over all readings and the reading that gave it; the
/// query as typed wins a tie.
fn best(readings: &[Vec<Word>], names: &Names) -> Option<(u8, usize)> {
    let mut found: Option<(u8, usize)> = None;
    for (at, reading) in readings.iter().enumerate() {
        if let Some(level) = rank(reading, names) {
            if found.is_none_or(|(have, _)| level < have) {
                found = Some((level, at));
            }
        }
    }
    found
}

/// The parts of the shown name the words of the reading stand for.
fn marks(reading: &[Word], shown: &str) -> Vec<String> {
    let lower = shown.to_lowercase();
    let chars: Vec<char> = shown.chars().collect();
    let key = translit::key(shown);
    let mut out: Vec<String> = Vec::new();
    for word in reading {
        if lower.contains(&word.text) {
            out.push(word.text.clone());
            continue;
        }
        let by_key = if word.key.is_empty() { None } else { key.find(&word.key) };
        let found = by_key.or_else(|| word.tail.as_deref().and_then(|tail| key.find(tail)));
        if let Some((from, to)) = found {
            out.push(chars[from..to.min(chars.len())].iter().collect());
        }
    }
    out
}

/// Looks through the folder `start` (empty: the whole storage) and
/// everything below it. `hidden` tells which paths this viewer must not
/// see. Runs on a blocking thread.
pub fn run(state: &AppState, start: &str, words: &[String], limit: usize, hidden: &dyn Fn(&str) -> bool) -> ApiResult<Found> {
    state.index.settle(INDEX_WAIT);
    let readings = readings(words);
    let metas: HashMap<String, MetaRow> = db::all_meta(&state.db())?;
    let inside = |path: &str| start.is_empty() || path.strip_prefix(start).is_some_and(|rest| rest.starts_with('/'));
    // The longest word of each reading stands in a name on disk, or in a
    // shown name or a title. The first are found by the index; the others
    // are few (only what people named or described has them) and are
    // looked up one by one.
    let longest: Vec<&Word> = readings.iter().filter_map(|reading| reading.iter().max_by_key(|w| w.text.chars().count())).collect();
    let fits = |text: &str| {
        let lower = text.to_lowercase();
        let key = translit::plain(text);
        longest.iter().any(|w| {
            lower.contains(&w.text) || (!w.key.is_empty() && key.contains(&w.key)) || w.tail.as_deref().is_some_and(|tail| key.contains(tail))
        })
    };
    let named: Vec<&String> = metas
        .iter()
        .filter(|(path, meta)| inside(path) && (meta.label.as_deref().is_some_and(&fits) || (!meta.title.is_empty() && fits(&meta.title))))
        .map(|(path, _)| path)
        .collect();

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
        let shown = meta.label.clone().unwrap_or_else(|| name.clone());
        let names = Names::of(&name, &shown, &meta.title);
        let Some((rank, reading)) = best(&readings, &names) else { return };
        total += 1;
        let folder = db::parent_of(&row.path).to_string();
        // The trail and the marks are worked out at the end, for the hits
        // that are given back only.
        hits.push(Hit {
            path: row.path,
            folder,
            trail: Vec::new(),
            name,
            dir: row.dir,
            size: row.size,
            mtime: row.mtime,
            meta,
            marks: Vec::new(),
            rank,
            key: names.shown,
            reading,
        });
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
        for word in &longest {
            db::index_find(&conn, &word.text, &word.key, word.tail.as_deref().unwrap_or(""), start, &mut take)?;
        }
    }
    hits.sort_by(better);
    hits.truncate(limit);
    for hit in &mut hits {
        // The names of the folders on the way, as people see them.
        let mut at = String::new();
        for part in hit.folder.split('/').filter(|p| !p.is_empty()) {
            at = join_rel(&at, part);
            hit.trail.push(metas.get(&at).and_then(|m| m.label.clone()).unwrap_or_else(|| part.to_string()));
        }
        hit.marks = marks(&readings[hit.reading], hit.meta.label.as_deref().unwrap_or(&hit.name));
    }
    Ok(Found { hits, total, partial: state.index.building() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(query: &str) -> Vec<String> {
        words(query).unwrap()
    }

    fn r(query: &str, disk: &str, shown: &str, title: &str) -> Option<u8> {
        best(&readings(&w(query)), &Names::of(disk, shown, title)).map(|(level, _)| level)
    }

    fn m(query: &str, shown: &str) -> Vec<String> {
        let readings = readings(&w(query));
        let (_, reading) = best(&readings, &Names::of(shown, shown, "")).unwrap();
        marks(&readings[reading], shown)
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

    #[test]
    fn the_other_alphabet_finds_the_name_too() {
        // A name in Russian, put on disk as it is: found in Latin letters,
        // in either spelling.
        assert_eq!(r("smysl", "Смысл.mp3", "Смысл.mp3", ""), Some(0));
        assert_eq!(r("smisl", "Смысл.mp3", "Смысл.mp3", ""), Some(0));
        assert_eq!(r("smy", "Глубокий смысл.mp3", "Глубокий смысл.mp3", ""), Some(2));
        // A name in Latin letters: found in Russian.
        assert_eq!(r("смысл", "smysl.mp3", "smysl.mp3", ""), Some(0));
        assert_eq!(r("смысл", "Smisl zhizni.mp3", "Smisl zhizni.mp3", ""), Some(1));
        assert_eq!(r("отчет", "Otchiot za mai.docx", "Отчёт за май.docx", ""), Some(1));
        // Several words, each in its own alphabet.
        assert_eq!(r("smysl жизни", "Смысл жизни.mp3", "Смысл жизни.mp3", ""), Some(0));
        // The title counts the same way.
        assert_eq!(r("valensiya", "img_0001.jpg", "img_0001.jpg", "Отпуск в Валенсии"), None);
        assert_eq!(r("valensii", "img_0001.jpg", "img_0001.jpg", "Отпуск в Валенсии"), Some(4));
        assert_eq!(r("recept", "Борщ рецепт.pdf", "Борщ рецепт.pdf", ""), Some(2));
        assert_eq!(r("det", "Детский сад.jpg", "Детский сад.jpg", ""), Some(1));
        // Half of a pair of letters, on the way to the whole word.
        assert_eq!(r("sak", "Сахаров.pdf", "Сахаров.pdf", ""), Some(1));
        assert_eq!(r("sakh", "Сахаров.pdf", "Сахаров.pdf", ""), Some(1));
        // Another word stays another word.
        assert_eq!(r("smusl", "Смысл.mp3", "Смысл.mp3", ""), None);
        assert_eq!(r("мысли", "smysl.mp3", "smysl.mp3", ""), None);
    }

    #[test]
    fn the_wrong_keyboard_layout_is_understood() {
        assert_eq!(r("cvsck", "Смысл.mp3", "Смысл.mp3", ""), Some(0));
        assert_eq!(r("cvsck", "smysl.mp3", "smysl.mp3", ""), Some(0));
        assert_eq!(r("ьгышс", "music", "music", ""), Some(0));
        assert_eq!(r("ащещ", "Foto 2024", "Foto 2024", ""), Some(1));
        // What was typed as meant comes first on a tie.
        assert_eq!(r("fo", "fo", "fo", ""), Some(0));
    }

    #[test]
    fn the_part_that_fitted_is_marked() {
        assert_eq!(m("julia", "Julia - Song.mp3"), vec!["julia"]);
        assert_eq!(m("smysl", "Глубокий Смысл.mp3"), vec!["Смысл"]);
        assert_eq!(m("смысл", "Smysl zhizni.mp3"), vec!["Smysl"]);
        assert_eq!(m("cvsck", "Глубокий Смысл.mp3"), vec!["смысл"]);
        assert_eq!(m("sak mp3", "Сахаров.mp3"), vec!["Сах", "mp3"]);
    }
}
