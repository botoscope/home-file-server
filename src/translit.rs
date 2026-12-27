//! Names compared the way people type them.
//!
//! A file called "Смысл.mp3" has to be found by "smysl" and by "smisl", and
//! a file called "smysl.mp3" by "смысл". For that every name and every
//! query gets a key: the text in plain Latin letters with the usual
//! differences between spellings taken away. Two texts that sound the same
//! get the same key, whatever alphabet they are written in.
//!
//! A query typed on the wrong keyboard layout ("cvsck" for "смысл") is
//! read the other way too, see `layouts`.

/// Bump when the rules of `key` change: the keys kept in the index are
/// then written anew at the next start (the database only, no disk work).
pub const KEY_RULES: &str = "1";
/// A key shorter than this says too little to search by.
pub const KEY_MIN: usize = 2;

/// Spellings of one sound, longest first: "щ" is written "shch" or "sch",
/// "х" is written "kh" or "h", "ц" is written "ts" or "c".
const FOLDS: [(&[u8], &[u8]); 4] = [(b"shch", b"sh"), (b"sch", b"sh"), (b"kh", b"h"), (b"ts", b"c")];

/// The key of a text, with the place every letter of the key came from.
pub struct Key {
    /// Plain lower-case Latin letters, digits and punctuation.
    pub text: String,
    /// For every byte of `text`: the characters `[from, to)` of the source.
    spans: Vec<(usize, usize)>,
}

impl Key {
    /// Where in the source the part with this key lies, in characters.
    pub fn find(&self, needle: &str) -> Option<(usize, usize)> {
        if needle.is_empty() {
            return None;
        }
        let at = self.text.find(needle)?;
        Some((self.spans[at].0, self.spans[at + needle.len() - 1].1))
    }
}

pub fn key(text: &str) -> Key {
    // Letter by letter into Latin: "я" is "ia", "ж" is "zh".
    let mut letters: Vec<(u8, usize, usize)> = Vec::with_capacity(text.len());
    for (at, original) in text.chars().enumerate() {
        let c = original.to_lowercase().next().unwrap_or(original);
        let mut single = [0u8; 4];
        let latin: &str = match c {
            // Written "е" as often as not.
            'ё' => "e",
            // People type "h" for it; "kh" is folded to the same below.
            'х' => "h",
            _ if c.is_ascii() => c.encode_utf8(&mut single),
            _ => deunicode::deunicode_char(c).unwrap_or(""),
        };
        for byte in latin.bytes() {
            let byte = match byte.to_ascii_lowercase() {
                // The soft and the hard sign, and quotes in general.
                b'\'' | b'"' | b'`' => continue,
                // "smysl" and "smisl", "yulia" and "julia".
                b'y' | b'j' => b'i',
                other => other,
            };
            letters.push((byte, at, at + 1));
        }
    }
    let mut folded: Vec<(u8, usize, usize)> = Vec::with_capacity(letters.len());
    let mut at = 0;
    while at < letters.len() {
        let rest = &letters[at..];
        let fold = FOLDS.iter().find(|(from, _)| rest.len() >= from.len() && rest.iter().zip(from.iter()).all(|(l, b)| l.0 == *b));
        match fold {
            Some((from, to)) => {
                let (start, end) = (rest[0].1, rest[from.len() - 1].2);
                folded.extend(to.iter().map(|b| (*b, start, end)));
                at += from.len();
            }
            None => {
                folded.push(letters[at]);
                at += 1;
            }
        }
    }
    // A doubled letter is one: "Anna" and "Ana", "ий" and "и".
    let mut out: Vec<(u8, usize, usize)> = Vec::with_capacity(folded.len());
    for letter in folded {
        match out.last_mut() {
            Some(last) if last.0 == letter.0 && letter.0.is_ascii_alphabetic() => last.2 = letter.2,
            _ => out.push(letter),
        }
    }
    Key { text: out.iter().map(|l| l.0 as char).collect(), spans: out.iter().map(|l| (l.1, l.2)).collect() }
}

/// The key alone.
pub fn plain(text: &str) -> String {
    key(text).text
}

/// A query is typed letter by letter, and the last letters may be the
/// first half of a pair that is one letter in the key: "sak" on the way to
/// "sakharov", whose key is "saharov". Gives the key such a query may
/// stand for, if there is one.
pub fn tail(key: &str) -> Option<String> {
    let turned = if let Some(head) = key.strip_suffix("shc") {
        format!("{head}sh")
    } else if let Some(head) = key.strip_suffix("sc") {
        format!("{head}sh")
    } else if let Some(head) = key.strip_suffix('k') {
        format!("{head}h")
    } else if let Some(head) = key.strip_suffix('t') {
        format!("{head}c")
    } else {
        return None;
    };
    (turned.len() >= KEY_MIN).then_some(turned)
}

// The same keys on the English, the Russian and the Ukrainian layout.
const EN: &str = "`qwertyuiop[]asdfghjkl;'zxcvbnm,./";
const RU: &str = "ёйцукенгшщзхъфывапролджэячсмитьбю.";
const UK: &str = "'йцукенгшщзхїфівапролджєячсмитьбю.";

/// The query as it reads when it was typed with the wrong keyboard layout
/// switched on: "cvsck" is "смысл", "ьгышс" is "music". Lower case in,
/// lower case out; empty when the query has no other reading.
pub fn layouts(query: &str) -> Vec<String> {
    let letters = || query.chars().filter(|c| c.is_alphabetic());
    let swap = |from: &str, to: &str| -> String {
        query.chars().map(|c| from.chars().position(|f| f == c).and_then(|at| to.chars().nth(at)).unwrap_or(c)).collect()
    };
    let mut out: Vec<String> = Vec::new();
    if letters().next().is_none() {
        return out;
    }
    if letters().all(|c| c.is_ascii()) {
        out.push(swap(EN, RU));
        out.push(swap(EN, UK));
    } else if letters().all(|c| RU.contains(c) || UK.contains(c)) {
        let both: String = query
            .chars()
            .map(|c| {
                let at = RU.chars().position(|f| f == c).or_else(|| UK.chars().position(|f| f == c));
                at.and_then(|at| EN.chars().nth(at)).unwrap_or(c)
            })
            .collect();
        out.push(both);
    }
    out.retain(|reading| reading != query);
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_word_in_two_alphabets_has_one_key() {
        assert_eq!(plain("Смысл"), "smisl");
        assert_eq!(plain("smysl"), "smisl");
        assert_eq!(plain("SMISL"), "smisl");
        assert_eq!(plain("Юлия"), plain("Yulia"));
        assert_eq!(plain("Юлия"), plain("Julia"));
        assert_eq!(plain("Отчёт"), plain("Otchet"));
        assert_eq!(plain("Отчет"), plain("Отчёт"));
        assert_eq!(plain("Хорошо"), plain("khorosho"));
        assert_eq!(plain("Хорошо"), plain("horosho"));
        assert_eq!(plain("Борщ"), plain("borshch"));
        assert_eq!(plain("Борщ"), plain("borsch"));
        assert_eq!(plain("Семья"), plain("semya"));
        assert_eq!(plain("Рецепт"), plain("recept"));
        assert_eq!(plain("Центр"), plain("tsentr"));
        assert_eq!(plain("Центр"), plain("centr"));
        assert_eq!(plain("Анна"), plain("Ana"));
        assert_eq!(plain("Сімейний архів"), plain("simeinyi arkhiv"));
        assert_eq!(plain("Canción"), "cancion");
    }

    #[test]
    fn digits_and_punctuation_stay() {
        assert_eq!(plain("IMG_2000 (1).jpg"), "img_2000 (1).ipg");
        assert_eq!(plain("Don't"), "dont");
        assert_ne!(plain("2000"), plain("200"));
    }

    #[test]
    fn the_part_of_the_name_behind_a_key_is_known() {
        let name = "Глубокий Смысл.mp3";
        let found = key(name).find(&plain("smysl")).unwrap();
        assert_eq!(name.chars().skip(found.0).take(found.1 - found.0).collect::<String>(), "Смысл");
        let name = "Борщ и щи";
        let found = key(name).find(&plain("borsch")).unwrap();
        assert_eq!(name.chars().skip(found.0).take(found.1 - found.0).collect::<String>(), "Борщ");
        assert!(key(name).find("pizza").is_none());
    }

    #[test]
    fn a_half_typed_pair_of_letters_still_fits() {
        assert_eq!(tail("sak").as_deref(), Some("sah"));
        assert!(plain("Сахаров").contains("sah"));
        assert_eq!(tail("borsc").as_deref(), Some("borsh"));
        assert_eq!(tail("borshc").as_deref(), Some("borsh"));
        assert_eq!(tail("det").as_deref(), Some("dec"));
        assert!(plain("Детский").contains("dec"));
        assert_eq!(tail("smisl"), None);
        assert_eq!(tail("k"), None);
    }

    #[test]
    fn a_query_typed_on_the_wrong_layout_is_read_the_other_way() {
        // The key that is "ы" on the Russian layout is "і" on the Ukrainian one.
        assert_eq!(layouts("cvsck"), vec!["смысл", "смісл"]);
        assert_eq!(layouts("ghbdtn vbh"), vec!["привет мир"]);
        assert_eq!(layouts("ьгышс"), vec!["music"]);
        assert_eq!(layouts("ащещ"), vec!["foto"]);
        assert_eq!(layouts("2024"), Vec::<String>::new());
        // Two alphabets in one query: typed on purpose.
        assert_eq!(layouts("фото jpg"), Vec::<String>::new());
    }
}
