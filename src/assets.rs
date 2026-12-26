//! The frontend, compiled into the executable.

use std::sync::OnceLock;

use axum::extract::Path;
use axum::http::header::{
    ACCEPT_LANGUAGE, CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, VARY, X_CONTENT_TYPE_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

use crate::state::to_hex;

const INDEX: &str = include_str!("../web/index.html");

/// Cookie with the language a person picked in the settings.
pub const LANG_COOKIE: &str = "fs_lang";

/// Language of the page when nothing else fits.
const DEFAULT_LANG: &str = "en";

/// Every text of the page, one file per language. The first one is the
/// default.
const STRINGS: &[(&str, &str, &str)] = &[
    ("en", "strings.en.js", include_str!("../web/strings.en.js")),
    ("ru", "strings.ru.js", include_str!("../web/strings.ru.js")),
    ("uk", "strings.uk.js", include_str!("../web/strings.uk.js")),
    ("es", "strings.es.js", include_str!("../web/strings.es.js")),
    ("fr", "strings.fr.js", include_str!("../web/strings.fr.js")),
    ("it", "strings.it.js", include_str!("../web/strings.it.js")),
    ("de", "strings.de.js", include_str!("../web/strings.de.js")),
];

const JS: &str = "text/javascript; charset=utf-8";

const FILES: &[(&str, &str, &str)] = &[
    ("app.css", "text/css; charset=utf-8", include_str!("../web/app.css")),
    ("icons.js", JS, include_str!("../web/icons.js")),
    ("app.js", JS, include_str!("../web/app.js")),
];

const CSP: &str = "default-src 'self'; img-src 'self' data:; media-src 'self'; \
                   style-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

/// Short hash of all frontend files. It is put into the asset URLs, so a
/// new build is picked up by browsers without a manual cache reset.
fn version() -> &'static str {
    static VERSION: OnceLock<String> = OnceLock::new();
    VERSION.get_or_init(|| {
        let mut hasher = Sha256::new();
        hasher.update(INDEX.as_bytes());
        for (_, _, body) in FILES.iter().chain(STRINGS) {
            hasher.update(body.as_bytes());
        }
        to_hex(&hasher.finalize()[..6])
    })
}

/// The supported language this code stands for: "ru", "ru-RU" and "RU"
/// all give "ru".
fn supported(code: &str) -> Option<&'static str> {
    let primary = code.trim().split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    STRINGS.iter().map(|(lang, _, _)| *lang).find(|lang| *lang == primary)
}

/// Language of the page for this request: the one picked in the settings
/// (a cookie), else the first language of the browser that the page has,
/// else English.
pub fn pick_lang(headers: &HeaderMap) -> &'static str {
    let cookies = headers.get_all(COOKIE).iter().filter_map(|value| value.to_str().ok());
    for pair in cookies.flat_map(|line| line.split(';')) {
        if let Some((name, value)) = pair.trim().split_once('=') {
            if name == LANG_COOKIE {
                if let Some(lang) = supported(value) {
                    return lang;
                }
            }
        }
    }
    // Browsers list their languages in the order of preference.
    let accepted = headers.get(ACCEPT_LANGUAGE).and_then(|value| value.to_str().ok()).unwrap_or("");
    accepted
        .split(',')
        .filter_map(|item| supported(item.split(';').next().unwrap_or("")))
        .next()
        .unwrap_or(DEFAULT_LANG)
}

pub async fn index(headers: HeaderMap) -> Response {
    let page = INDEX.replace("{{v}}", version()).replace("{{lang}}", pick_lang(&headers));
    (
        [
            (CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
            (CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            (VARY, HeaderValue::from_static("Cookie, Accept-Language")),
            (CONTENT_SECURITY_POLICY, HeaderValue::from_static(CSP)),
            (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
        ],
        page,
    )
        .into_response()
}

pub async fn asset(Path(name): Path<String>) -> Response {
    let strings = STRINGS.iter().map(|(_, file, body)| (*file, JS, *body));
    let found = FILES.iter().copied().chain(strings).find(|(file, _, _)| *file == name);
    match found {
        Some((_, content_type, body)) => (
            [
                (CONTENT_TYPE, HeaderValue::from_static(content_type)),
                (CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable")),
                (X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")),
            ],
            body,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(cookie: Option<&str>, accept: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(cookie) = cookie {
            headers.insert(COOKIE, HeaderValue::from_str(cookie).unwrap());
        }
        if let Some(accept) = accept {
            headers.insert(ACCEPT_LANGUAGE, HeaderValue::from_str(accept).unwrap());
        }
        headers
    }

    #[test]
    fn language_of_the_page() {
        assert_eq!(pick_lang(&request(None, None)), "en");
        assert_eq!(pick_lang(&request(None, Some("uk-UA,uk;q=0.9,en;q=0.8"))), "uk");
        assert_eq!(pick_lang(&request(None, Some("pl-PL,pl;q=0.9,de;q=0.8,en;q=0.7"))), "de");
        assert_eq!(pick_lang(&request(None, Some("ja"))), "en");
        // The choice made in the settings wins over the browser.
        assert_eq!(pick_lang(&request(Some("fs_session=abc; fs_lang=es"), Some("ru-RU,ru"))), "es");
        assert_eq!(pick_lang(&request(Some("fs_lang=xx"), Some("it"))), "it");
        assert_eq!(pick_lang(&request(Some("fs_lang=../../etc"), None)), "en");
    }

    #[test]
    fn every_language_has_its_file() {
        for (lang, file, body) in STRINGS {
            assert_eq!(*file, format!("strings.{lang}.js"));
            assert!(body.contains(&format!("lang: '{lang}'")), "{file} must say its language");
        }
    }
}
