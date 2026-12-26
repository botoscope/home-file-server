//! Sign-in: PIN and super-password hashing, sessions, permissions and
//! signed direct links.

use argon2::password_hash::{PasswordHash, SaltString};
use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use axum::extract::FromRequestParts;
use axum::http::header::COOKIE;
use axum::http::request::Parts;
use axum::http::HeaderMap;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::db;
use crate::error::{ApiError, ApiResult};
use crate::state::{random_bytes, to_hex, AppState, Shared};

// Permission flags. Reading is allowed to every signed-in user, so
// "read only" is simply no flags at all.
pub const P_UPLOAD: u32 = 1 << 0;
pub const P_MKDIR: u32 = 1 << 1;
pub const P_RENAME: u32 = 1 << 2;
pub const P_MOVE: u32 = 1 << 3;
pub const P_DELETE: u32 = 1 << 4;
pub const P_META: u32 = 1 << 5;
pub const P_ALL: u32 = P_UPLOAD | P_MKDIR | P_RENAME | P_MOVE | P_DELETE | P_META;

/// How the admin is written in the journal and in "uploaded by".
/// User names cannot start with `@`, so it never clashes.
pub const ADMIN_ACTOR: &str = "@admin";

pub const SESSION_COOKIE: &str = "fs_session";
/// 400 days: the longest lifetime browsers accept. Renewed on every visit.
const COOKIE_MAX_AGE: u64 = 400 * 24 * 3600;

pub const MIN_PIN_LEN: usize = 4;
pub const MIN_PASSWORD_LEN: usize = 8;

fn argon() -> Argon2<'static> {
    let params = Params::new(19 * 1024, 2, 1, None).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Hashes a PIN or the super-password (Argon2id, random salt).
pub fn hash_secret(secret: &str) -> String {
    let salt = SaltString::encode_b64(&random_bytes(16)).expect("valid salt");
    argon()
        .hash_password(secret.as_bytes(), &salt)
        .expect("argon2 hashing")
        .to_string()
}

pub fn verify_secret(secret: &str, hash: &str) -> bool {
    match PasswordHash::new(hash) {
        Ok(parsed) => argon().verify_password(secret.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Who {
    Admin,
    User(i64),
}

/// Tells whose secret was typed. Every hash is checked on every call, so
/// the time taken does not reveal which account matched.
pub fn identify(secret: &str, admin_hash: &str, users: &[(i64, String)]) -> Option<Who> {
    let mut found = None;
    if verify_secret(secret, admin_hash) {
        found = Some(Who::Admin);
    }
    for (id, hash) in users {
        if verify_secret(secret, hash) && found.is_none() {
            found = Some(Who::User(*id));
        }
    }
    found
}

pub fn new_token() -> String {
    to_hex(&random_bytes(32))
}

/// Only the hash of a session token is stored in the database.
pub fn token_hash(token: &str) -> String {
    to_hex(&Sha256::digest(token.as_bytes()))
}

pub fn session_cookie(token: &str) -> String {
    format!("{SESSION_COOKIE}={token}; Path=/; Max-Age={COOKIE_MAX_AGE}; HttpOnly; SameSite=Lax")
}

pub fn clear_cookie() -> String {
    format!("{SESSION_COOKIE}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax")
}

/// Extracts the session token from the Cookie header.
pub fn cookie_token(headers: &HeaderMap) -> Option<String> {
    for value in headers.get_all(COOKIE) {
        let Ok(text) = value.to_str() else { continue };
        for pair in text.split(';') {
            if let Some((name, value)) = pair.trim().split_once('=') {
                if name == SESSION_COOKIE && value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Some(value.to_string());
                }
            }
        }
    }
    None
}

/// The signed-in person behind a request.
#[derive(Debug, Clone)]
pub struct Principal {
    pub session_id: i64,
    /// Row id of the user; the administrator has none.
    pub user_id: Option<i64>,
    pub name: String,
    pub is_admin: bool,
    pub perms: u32,
}

impl Principal {
    pub fn can(&self, perm: u32) -> bool {
        self.is_admin || self.perms & perm == perm
    }

    pub fn require(&self, perm: u32) -> ApiResult<()> {
        if self.can(perm) {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    pub fn require_admin(&self) -> ApiResult<()> {
        if self.is_admin {
            Ok(())
        } else {
            Err(ApiError::forbidden())
        }
    }

    /// Key of this person's own data (listening positions). It is the row
    /// id and not the name, so a renamed user keeps the data.
    pub fn who(&self) -> String {
        match self.user_id {
            Some(id) if !self.is_admin => format!("u{id}"),
            _ => "admin".to_string(),
        }
    }

    /// Name written to the journal.
    pub fn actor(&self) -> &str {
        if self.is_admin {
            ADMIN_ACTOR
        } else {
            &self.name
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "admin": self.is_admin,
            "perms": if self.is_admin { P_ALL } else { self.perms },
        })
    }
}

pub fn from_headers(state: &AppState, headers: &HeaderMap) -> Option<Principal> {
    let token = cookie_token(headers)?;
    let row = db::find_session(&state.db(), &token_hash(&token)).ok()??;
    principal_of(row)
}

/// The person behind a session, for a direct link that names its session.
pub fn from_session(state: &AppState, session_id: i64) -> Option<Principal> {
    principal_of(db::session_by_id(&state.db(), session_id).ok()??)
}

fn principal_of(row: db::SessionRow) -> Option<Principal> {
    if row.is_admin {
        return Some(Principal { session_id: row.id, user_id: None, name: String::new(), is_admin: true, perms: P_ALL });
    }
    // A session whose user was deleted is gone with the user (cascade),
    // but stay on the safe side.
    let user_id = row.user_id?;
    Some(Principal {
        session_id: row.id,
        user_id: Some(user_id),
        name: row.name?,
        is_admin: false,
        perms: row.perms.unwrap_or(0) & P_ALL,
    })
}

impl FromRequestParts<Shared> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &Shared) -> Result<Self, ApiError> {
        from_headers(state, &parts.headers).ok_or_else(ApiError::auth)
    }
}

// ------------------------------------------------------------ direct links
//
// An external player has no session cookie, so a direct link carries a
// signature instead. It is bound to one file and to the session that made
// it: signing out or deleting the user kills the link.

fn link_mac(secret: &[u8], session_id: i64, rel_path: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac accepts any key length");
    mac.update(session_id.to_string().as_bytes());
    mac.update(b"\n");
    mac.update(rel_path.as_bytes());
    to_hex(&mac.finalize().into_bytes()[..16])
}

pub fn link_signature(state: &AppState, session_id: i64, rel_path: &str) -> String {
    link_mac(&state.secret, session_id, rel_path)
}

pub fn check_link(state: &AppState, session_id: i64, rel_path: &str, signature: &str) -> bool {
    let expected = link_mac(&state.secret, session_id, rel_path);
    if expected.len() != signature.len() {
        return false;
    }
    // Constant-time comparison.
    let diff = expected
        .bytes()
        .zip(signature.bytes())
        .fold(0u8, |acc, (a, b)| acc | (a ^ b));
    diff == 0 && db::session_exists(&state.db(), session_id).unwrap_or(false)
}
