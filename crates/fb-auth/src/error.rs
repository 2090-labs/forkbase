//! What a call that fails answers: an HTTP status and `{"error": "<code>", "message": "<what to do>"}`.

use axum::extract::{FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde::de::DeserializeOwned;
use serde_json::json;

#[derive(Debug)]
pub struct Fail {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

pub type Res<T> = Result<T, Fail>;

impl Fail {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Fail {
        Fail { status, code, message: message.into() }
    }
    pub fn bad(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::BAD_REQUEST, "bad_request", m)
    }
    pub fn unauthorized(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::UNAUTHORIZED, "unauthorized", m)
    }
    pub fn forbidden(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::FORBIDDEN, "forbidden", m)
    }
    pub fn not_found(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::NOT_FOUND, "not_found", m)
    }
    pub fn conflict(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::CONFLICT, "conflict", m)
    }
    pub fn upstream(m: impl Into<String>) -> Fail {
        Fail::new(StatusCode::BAD_GATEWAY, "upstream", m)
    }
    /// Something broke on this side: the detail goes to the log, the caller gets a plain message.
    pub fn internal(e: impl std::fmt::Display) -> Fail {
        tracing::error!("auth: {e}");
        Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", "something went wrong on the server: try again")
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.status, Json(json!({"error": self.code, "message": self.message}))).into_response()
    }
}

impl From<fb_db::DbError> for Fail {
    fn from(e: fb_db::DbError) -> Fail {
        Fail::internal(e)
    }
}

impl From<fb_db::tokio_postgres::Error> for Fail {
    fn from(e: fb_db::tokio_postgres::Error) -> Fail {
        Fail::internal(fb_db::sql_words(&e))
    }
}

/// A JSON body whose mistakes answer in the same shape as every other failure.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Send> FromRequest<S> for Body<T> {
    type Rejection = Fail;
    async fn from_request(req: Request, state: &S) -> Result<Self, Fail> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Body(v)),
            Err(e) => Err(Fail::bad(e.body_text())),
        }
    }
}

/// Whether a database error is a unique-key violation (two requests made the same row at once).
pub fn is_unique(e: &fb_db::tokio_postgres::Error) -> bool {
    e.code().is_some_and(|c| c.code() == "23505")
}
