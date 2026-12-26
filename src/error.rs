//! API error type. The server only sends short error codes; the texts for
//! people live in the frontend (`web/strings.<language>.js`).

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

/// The error code of a response, kept with it so that a middleware can log it.
#[derive(Clone, Copy)]
pub struct ErrorCode(pub &'static str);

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub extra: Option<(&'static str, Value)>,
}

pub type ApiResult<T> = Result<T, ApiError>;

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str) -> Self {
        ApiError { status, code, extra: None }
    }

    pub fn with(mut self, key: &'static str, value: impl Into<Value>) -> Self {
        self.extra = Some((key, value.into()));
        self
    }

    pub fn bad(code: &'static str) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code)
    }

    pub fn auth() -> Self {
        Self::new(StatusCode::UNAUTHORIZED, "auth")
    }

    pub fn forbidden() -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden")
    }

    pub fn not_found() -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found")
    }

    pub fn exists() -> Self {
        Self::new(StatusCode::CONFLICT, "exists")
    }

    pub fn protected() -> Self {
        Self::new(StatusCode::FORBIDDEN, "protected")
    }

    pub fn setup_required() -> Self {
        Self::new(StatusCode::CONFLICT, "setup_required")
    }

    pub fn internal() -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal")
    }

    pub fn locked(seconds: u64) -> Self {
        Self::new(StatusCode::TOO_MANY_REQUESTS, "locked").with("retry", seconds)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.code });
        if let Some((key, value)) = self.extra {
            body[key] = value;
        }
        let mut response = (self.status, Json(body)).into_response();
        response.extensions_mut().insert(ErrorCode(self.code));
        response
    }
}

impl From<std::io::Error> for ApiError {
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind;
        match e.kind() {
            ErrorKind::NotFound => ApiError::not_found(),
            ErrorKind::AlreadyExists => ApiError::exists(),
            ErrorKind::PermissionDenied => {
                crate::log_warn!("file system: {e}");
                ApiError::new(StatusCode::FORBIDDEN, "io_denied")
            }
            _ => {
                crate::log_error!("file system: {e}");
                ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "io")
            }
        }
    }
}

impl From<rusqlite::Error> for ApiError {
    fn from(e: rusqlite::Error) -> Self {
        crate::log_error!("database: {e}");
        ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "db")
    }
}

impl From<tokio::task::JoinError> for ApiError {
    fn from(e: tokio::task::JoinError) -> Self {
        crate::log_error!("task: {e}");
        ApiError::internal()
    }
}
