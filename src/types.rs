//! File types: the kind shown in the interface, the MIME type, and a small
//! content sniffer used to explain files of an unknown type.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    Image,
    Video,
    Audio,
    Text,
    Pdf,
    Doc,
    Sheet,
    Archive,
    Code,
    Unknown,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Folder => "folder",
            Kind::Image => "image",
            Kind::Video => "video",
            Kind::Audio => "audio",
            Kind::Text => "text",
            Kind::Pdf => "pdf",
            Kind::Doc => "doc",
            Kind::Sheet => "sheet",
            Kind::Archive => "archive",
            Kind::Code => "code",
            Kind::Unknown => "unknown",
        }
    }
}

pub const OCTET_STREAM: &str = "application/octet-stream";

/// Extension of a file name in lower case, without the dot.
/// A leading dot (`.gitignore`) is not an extension.
pub fn ext_of(name: &str) -> Option<String> {
    let idx = name.rfind('.')?;
    if idx == 0 || idx + 1 == name.len() {
        return None;
    }
    Some(name[idx + 1..].to_lowercase())
}

/// Kind and MIME type by file name.
pub fn classify(name: &str) -> (Kind, &'static str) {
    match ext_of(name) {
        Some(ext) => by_ext(&ext),
        None => (Kind::Unknown, OCTET_STREAM),
    }
}

fn by_ext(ext: &str) -> (Kind, &'static str) {
    use Kind::*;
    match ext {
        // Images
        "jpg" | "jpeg" | "jpe" | "jfif" => (Image, "image/jpeg"),
        "png" => (Image, "image/png"),
        "gif" => (Image, "image/gif"),
        "webp" => (Image, "image/webp"),
        "bmp" => (Image, "image/bmp"),
        "svg" => (Image, "image/svg+xml"),
        "ico" => (Image, "image/x-icon"),
        "avif" => (Image, "image/avif"),
        "heic" | "heif" => (Image, "image/heic"),
        "tif" | "tiff" => (Image, "image/tiff"),
        // Video
        "mp4" | "m4v" => (Video, "video/mp4"),
        "webm" => (Video, "video/webm"),
        "mkv" => (Video, "video/x-matroska"),
        "mov" => (Video, "video/quicktime"),
        "avi" => (Video, "video/x-msvideo"),
        "wmv" => (Video, "video/x-ms-wmv"),
        "flv" => (Video, "video/x-flv"),
        "mpg" | "mpeg" => (Video, "video/mpeg"),
        "3gp" => (Video, "video/3gpp"),
        "ts" | "m2ts" | "mts" => (Video, "video/mp2t"),
        "ogv" => (Video, "video/ogg"),
        // Audio
        "mp3" => (Audio, "audio/mpeg"),
        "wav" => (Audio, "audio/wav"),
        "flac" => (Audio, "audio/flac"),
        "ogg" | "oga" | "opus" => (Audio, "audio/ogg"),
        "m4a" => (Audio, "audio/mp4"),
        "aac" => (Audio, "audio/aac"),
        "wma" => (Audio, "audio/x-ms-wma"),
        "aif" | "aiff" => (Audio, "audio/aiff"),
        "mid" | "midi" => (Audio, "audio/midi"),
        "amr" => (Audio, "audio/amr"),
        // Plain text
        "txt" | "text" | "log" | "nfo" | "ini" | "cfg" | "conf" | "lst" => (Text, "text/plain"),
        "md" | "markdown" => (Text, "text/markdown"),
        "srt" | "sub" | "ass" | "ssa" => (Text, "text/plain"),
        "vtt" => (Text, "text/vtt"),
        // PDF
        "pdf" => (Pdf, "application/pdf"),
        // Documents
        "doc" => (Doc, "application/msword"),
        "docx" => (Doc, "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "odt" => (Doc, "application/vnd.oasis.opendocument.text"),
        "rtf" => (Doc, "application/rtf"),
        "ppt" => (Doc, "application/vnd.ms-powerpoint"),
        "pptx" => (Doc, "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "odp" => (Doc, "application/vnd.oasis.opendocument.presentation"),
        "epub" => (Doc, "application/epub+zip"),
        "fb2" => (Doc, "application/x-fictionbook+xml"),
        "djvu" | "djv" => (Doc, "image/vnd.djvu"),
        "mobi" => (Doc, "application/x-mobipocket-ebook"),
        "pages" => (Doc, "application/vnd.apple.pages"),
        // Spreadsheets
        "xls" => (Sheet, "application/vnd.ms-excel"),
        "xlsx" | "xlsm" => (Sheet, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "ods" => (Sheet, "application/vnd.oasis.opendocument.spreadsheet"),
        "csv" => (Sheet, "text/csv"),
        "tsv" => (Sheet, "text/tab-separated-values"),
        "numbers" => (Sheet, "application/vnd.apple.numbers"),
        // Archives
        "zip" => (Archive, "application/zip"),
        "rar" => (Archive, "application/vnd.rar"),
        "7z" => (Archive, "application/x-7z-compressed"),
        "tar" => (Archive, "application/x-tar"),
        "gz" | "tgz" => (Archive, "application/gzip"),
        "bz2" => (Archive, "application/x-bzip2"),
        "xz" => (Archive, "application/x-xz"),
        "zst" => (Archive, "application/zstd"),
        "iso" => (Archive, "application/x-iso9660-image"),
        "cab" => (Archive, "application/vnd.ms-cab-compressed"),
        "jar" => (Archive, "application/java-archive"),
        // Source code and markup
        "html" | "htm" => (Code, "text/html"),
        "css" => (Code, "text/css"),
        "js" | "mjs" | "cjs" => (Code, "text/javascript"),
        "json" => (Code, "application/json"),
        "xml" => (Code, "application/xml"),
        "yml" | "yaml" => (Code, "application/yaml"),
        "toml" => (Code, "application/toml"),
        "rs" => (Code, "text/x-rust"),
        "py" => (Code, "text/x-python"),
        "php" => (Code, "application/x-php"),
        "c" | "h" => (Code, "text/x-c"),
        "cpp" | "hpp" | "cc" | "cxx" => (Code, "text/x-c++"),
        "cs" => (Code, "text/x-csharp"),
        "java" => (Code, "text/x-java"),
        "kt" => (Code, "text/x-kotlin"),
        "go" => (Code, "text/x-go"),
        "rb" => (Code, "text/x-ruby"),
        "swift" => (Code, "text/x-swift"),
        "lua" => (Code, "text/x-lua"),
        "pl" => (Code, "text/x-perl"),
        "dart" => (Code, "text/x-dart"),
        "sh" => (Code, "application/x-sh"),
        "bat" | "cmd" => (Code, "application/x-bat"),
        "ps1" => (Code, "application/x-powershell"),
        "sql" => (Code, "application/sql"),
        "tsx" | "jsx" | "vue" => (Code, "text/plain"),
        _ => (Unknown, OCTET_STREAM),
    }
}

/// What a file looks like judging by its first bytes.
pub struct Sniff {
    /// Short code the frontend turns into a description.
    pub code: &'static str,
    pub mime: &'static str,
    /// Extension that would make the file recognised (empty if none).
    pub ext: &'static str,
}

fn sniffed(code: &'static str, mime: &'static str, ext: &'static str) -> Option<Sniff> {
    Some(Sniff { code, mime, ext })
}

pub fn sniff(buf: &[u8]) -> Option<Sniff> {
    let starts = |sig: &[u8]| buf.starts_with(sig);
    let at = |offset: usize, sig: &[u8]| buf.len() >= offset + sig.len() && &buf[offset..offset + sig.len()] == sig;

    if starts(b"\x89PNG\r\n\x1a\n") {
        return sniffed("png", "image/png", "png");
    }
    if starts(b"\xFF\xD8\xFF") {
        return sniffed("jpeg", "image/jpeg", "jpg");
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return sniffed("gif", "image/gif", "gif");
    }
    if starts(b"%PDF-") {
        return sniffed("pdf", "application/pdf", "pdf");
    }
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") {
        return sniffed("zip", "application/zip", "zip");
    }
    if starts(b"Rar!\x1a\x07") {
        return sniffed("rar", "application/vnd.rar", "rar");
    }
    if starts(b"7z\xBC\xAF\x27\x1C") {
        return sniffed("7z", "application/x-7z-compressed", "7z");
    }
    if starts(b"\x1F\x8B") {
        return sniffed("gzip", "application/gzip", "gz");
    }
    if starts(b"BZh") {
        return sniffed("bzip2", "application/x-bzip2", "bz2");
    }
    if starts(b"\xFD7zXZ\x00") {
        return sniffed("xz", "application/x-xz", "xz");
    }
    if starts(b"RIFF") {
        if at(8, b"WEBP") {
            return sniffed("webp", "image/webp", "webp");
        }
        if at(8, b"WAVE") {
            return sniffed("wav", "audio/wav", "wav");
        }
        if at(8, b"AVI ") {
            return sniffed("avi", "video/x-msvideo", "avi");
        }
    }
    if at(4, b"ftyp") {
        if at(8, b"heic") || at(8, b"heix") || at(8, b"mif1") {
            return sniffed("heic", "image/heic", "heic");
        }
        if at(8, b"avif") {
            return sniffed("avif", "image/avif", "avif");
        }
        if at(8, b"qt  ") {
            return sniffed("mov", "video/quicktime", "mov");
        }
        if at(8, b"M4A ") {
            return sniffed("m4a", "audio/mp4", "m4a");
        }
        return sniffed("mp4", "video/mp4", "mp4");
    }
    if starts(b"\x1A\x45\xDF\xA3") {
        return sniffed("matroska", "video/x-matroska", "mkv");
    }
    if starts(b"ID3") || starts(b"\xFF\xFB") || starts(b"\xFF\xF3") || starts(b"\xFF\xF2") {
        return sniffed("mp3", "audio/mpeg", "mp3");
    }
    if starts(b"OggS") {
        return sniffed("ogg", "audio/ogg", "ogg");
    }
    if starts(b"fLaC") {
        return sniffed("flac", "audio/flac", "flac");
    }
    if starts(b"MZ") {
        return sniffed("exe", "application/vnd.microsoft.portable-executable", "");
    }
    if starts(b"SQLite format 3\0") {
        return sniffed("sqlite", "application/vnd.sqlite3", "");
    }
    if starts(b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1") {
        return sniffed("ole", "application/x-ole-storage", "");
    }
    if starts(b"BM") && buf.len() > 26 {
        return sniffed("bmp", "image/bmp", "bmp");
    }
    if looks_like_text(buf) {
        return sniffed("text", "text/plain", "txt");
    }
    None
}

/// True for content with no binary control bytes (UTF-8, UTF-16 with a
/// byte order mark, or a single-byte encoding such as Windows-1251).
fn looks_like_text(buf: &[u8]) -> bool {
    if buf.is_empty() {
        return false;
    }
    if buf.starts_with(b"\xFF\xFE") || buf.starts_with(b"\xFE\xFF") {
        return true;
    }
    buf.iter().all(|&b| b >= 0x20 || matches!(b, b'\t' | b'\n' | b'\r' | 0x0C)) && !buf.contains(&0x7F)
}

/// Charset to announce for a text file, guessed from its beginning.
/// Files that are not valid UTF-8 are assumed to be Windows-1251, the usual
/// legacy encoding of Russian text files on Windows.
pub fn text_charset(buf: &[u8]) -> &'static str {
    if buf.starts_with(b"\xEF\xBB\xBF") {
        return "utf-8";
    }
    if buf.starts_with(b"\xFF\xFE") {
        return "utf-16le";
    }
    if buf.starts_with(b"\xFE\xFF") {
        return "utf-16be";
    }
    match std::str::from_utf8(buf) {
        Ok(_) => "utf-8",
        // A multi-byte character cut by the end of the sample is fine.
        Err(e) if e.error_len().is_none() => "utf-8",
        Err(_) => "windows-1251",
    }
}
