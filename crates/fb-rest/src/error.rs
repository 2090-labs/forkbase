//! A failed REST call answers as PostgREST does (supabase-js reads it): an HTTP status and
//! `{"code", "message", "details", "hint"}`, where `code` is a PostgREST code or the database's SQLSTATE.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use fb_auth::Role;
use serde_json::json;

#[derive(Debug, Clone)]
pub struct RestError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    pub details: Option<String>,
    pub hint: Option<String>,
}

pub type Res<T> = Result<T, RestError>;

impl RestError {
    pub fn new(status: StatusCode, code: &str, message: impl Into<String>) -> RestError {
        RestError { status, code: code.into(), message: message.into(), details: None, hint: None }
    }
    pub fn hint(mut self, h: impl Into<String>) -> RestError {
        self.hint = Some(h.into());
        self
    }
    /// The request can't be read (`PGRST100`).
    pub fn parse(m: impl Into<String>) -> RestError {
        RestError::new(StatusCode::BAD_REQUEST, "PGRST100", m)
    }
    /// No such table or view in the served schemas (`PGRST205`).
    pub fn no_table(schema: &str, table: &str) -> RestError {
        RestError::new(StatusCode::NOT_FOUND, "PGRST205", format!("no table or view {schema}.{table}"))
            .hint("check the name; a table made just now is seen within a second")
    }
    /// No such column (`PGRST204`).
    pub fn no_column(table: &str, column: &str) -> RestError {
        RestError::new(StatusCode::BAD_REQUEST, "PGRST204", format!("{table} has no column {column}"))
    }
    pub fn internal(e: impl std::fmt::Display) -> RestError {
        tracing::error!("rest: {e}");
        RestError::new(StatusCode::INTERNAL_SERVER_ERROR, "PGRST000", "something went wrong on the server: try again")
    }

    /// The database refused a statement: the status follows its SQLSTATE; the message is the database's own (its
    /// words name the policy or constraint, never data the caller couldn't read anyway).
    pub fn from_sql(e: &fb_db::tokio_postgres::Error, role: Role) -> RestError {
        let Some(d) = e.as_db_error() else { return RestError::internal(fb_db::sql_words(e)) };
        let code = d.code().code();
        let status = match code {
            "42501" if role == Role::Anon => StatusCode::UNAUTHORIZED,
            "42501" => StatusCode::FORBIDDEN,
            "23505" | "23503" => StatusCode::CONFLICT,
            "23502" | "23514" | "22P02" | "22007" | "22008" | "22003" | "22001" | "22023" | "42804" | "42883"
            | "2201W" | "2201X" | "22018" => StatusCode::BAD_REQUEST,
            "57014" => StatusCode::SERVICE_UNAVAILABLE,
            _ => {
                tracing::warn!("rest: {} ({code})", d.message());
                StatusCode::BAD_REQUEST
            }
        };
        RestError {
            status,
            code: code.to_string(),
            message: d.message().to_string(),
            details: d.detail().map(String::from),
            hint: d.hint().map(String::from).or_else(|| {
                (code == "42501").then(|| {
                    "grant the role this table (anon, authenticated) and check its row-level security policies".into()
                })
            }),
        }
    }

    pub fn from_auth(f: fb_auth::error::Fail) -> RestError {
        RestError::new(f.status, if f.status == StatusCode::UNAUTHORIZED { "PGRST301" } else { f.code }, f.message)
    }
}

impl IntoResponse for RestError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({"code": self.code, "message": self.message, "details": self.details, "hint": self.hint})),
        )
            .into_response()
    }
}
