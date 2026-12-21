//! One error type for every handler, answered as
//! `{"error": {"code": ..., "message": ..., "request_id": ...}}`.
//!
//! The codes are stable; the messages are for people; `request_id` is the one of the request's log
//! lines (and of its `x-request-id` header), so a report can be matched to the log. Nothing
//! internal (a database message, SQL) reaches the client, and the log gets only the kind of a
//! store error, never its text: the database's text may quote values of the row.

use axum::Json;
use axum::extract::rejection::{JsonRejection, PathRejection};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use django_orm_bridge::StoreError;
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// No token, or a token that is not (or no longer) valid. Always the same answer.
    #[error("authentication required")]
    Unauthorized,
    /// A refused login: unknown user, wrong password, inactive user, unusable or unsupported
    /// hash. Always the same answer.
    #[error("invalid username or password")]
    InvalidCredentials,
    /// A refused sign-in with a provider's token, whatever the reason. Always the same answer.
    #[error("the sign-in was refused")]
    ProviderRefused,
    /// Sign-in with a provider that has no configuration here.
    #[error("sign-in with this provider is not configured")]
    ProviderNotConfigured,
    /// An invitation that cannot be used: unknown, used, revoked or expired. Always the same answer.
    #[error(
        "this invitation link cannot be used: it was used already, was withdrawn, or has expired"
    )]
    InvitationRefused,
    /// A member of the family, but not one who may do this (only an organiser invites).
    #[error("only an organiser of the family may do this")]
    Forbidden,
    #[error("too many login attempts")]
    RateLimited { retry_after_secs: u64 },
    /// A user who has as many data connections open as one user may (`DATA_CONNECTIONS_PER_USER`).
    #[error(
        "too many data connections are open for this user: close one, or wait for an idle one to be closed"
    )]
    TooManyConnections,
    /// The token of a data connection could not be checked (the database did not answer): no
    /// refusal of the session, which the fronts keep. Nothing of the database's error is said.
    #[error("the session could not be checked: try again")]
    SessionUnchecked,
    /// Too many logins are waiting for the password hashing: try again shortly.
    #[error("the service is busy, try again shortly")]
    Busy { retry_after_secs: u64 },
    /// The request took longer than the service allows.
    #[error("the request took too long")]
    Timeout,
    /// Missing, or not reachable by this user: the two are not told apart.
    #[error("not found")]
    NotFound,
    #[error("method not allowed")]
    MethodNotAllowed,
    /// A value that is well formed JSON of the right type but not acceptable.
    #[error("{0}")]
    Validation(String),
    /// The body does not fit the request type (an unknown field, a wrong type, a missing field).
    #[error("{0}")]
    InvalidBody(String),
    #[error("the body is not valid JSON")]
    InvalidJson,
    #[error("send the body as application/json")]
    UnsupportedMediaType,
    #[error("the body is too large")]
    PayloadTooLarge,
    /// Logged where it is made; the client learns nothing more.
    #[error("internal error")]
    Internal,
}

impl ApiError {
    fn status_and_code(&self) -> (StatusCode, &'static str) {
        match self {
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            ApiError::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            ApiError::ProviderRefused => (StatusCode::UNAUTHORIZED, "provider_refused"),
            ApiError::ProviderNotConfigured => {
                (StatusCode::UNPROCESSABLE_ENTITY, "provider_not_configured")
            }
            ApiError::InvitationRefused => (StatusCode::UNPROCESSABLE_ENTITY, "invitation_refused"),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "forbidden"),
            ApiError::RateLimited { .. } => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
            ApiError::TooManyConnections => (StatusCode::TOO_MANY_REQUESTS, "too_many_connections"),
            ApiError::SessionUnchecked => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            ApiError::Busy { .. } => (StatusCode::SERVICE_UNAVAILABLE, "busy"),
            ApiError::Timeout => (StatusCode::SERVICE_UNAVAILABLE, "timeout"),
            ApiError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
            ApiError::MethodNotAllowed => (StatusCode::METHOD_NOT_ALLOWED, "method_not_allowed"),
            ApiError::Validation(_) => (StatusCode::UNPROCESSABLE_ENTITY, "validation_failed"),
            ApiError::InvalidBody(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_body"),
            ApiError::InvalidJson => (StatusCode::BAD_REQUEST, "invalid_json"),
            ApiError::UnsupportedMediaType => {
                (StatusCode::UNSUPPORTED_MEDIA_TYPE, "unsupported_media_type")
            }
            ApiError::PayloadTooLarge => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
            ApiError::Internal => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }

    /// A store error that a handler did not expect: `DoesNotExist` is 404; anything else is logged
    /// by its kind only (in the request's span, with its id) and answered as `internal`.
    pub fn store(error: StoreError) -> ApiError {
        match error {
            StoreError::DoesNotExist { .. } => ApiError::NotFound,
            other => {
                tracing::error!(kind = store_error_kind(&other), "store error");
                ApiError::Internal
            }
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(error: StoreError) -> ApiError {
        ApiError::store(error)
    }
}

impl From<JsonRejection> for ApiError {
    fn from(rejection: JsonRejection) -> ApiError {
        match rejection {
            // serde's text: "unknown field `x`, expected one of ...", "missing field `title`"
            JsonRejection::JsonDataError(e) => ApiError::InvalidBody(e.body_text()),
            JsonRejection::JsonSyntaxError(_) => ApiError::InvalidJson,
            JsonRejection::MissingJsonContentType(_) => ApiError::UnsupportedMediaType,
            JsonRejection::BytesRejection(e) if e.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                ApiError::PayloadTooLarge
            }
            _ => ApiError::InvalidJson,
        }
    }
}

impl From<PathRejection> for ApiError {
    /// An id that does not parse as the model's key type names no row this user can reach.
    fn from(_: PathRejection) -> ApiError {
        ApiError::NotFound
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_and_code();
        let request_id = REQUEST_ID.try_with(|id| id.clone()).ok();
        let body =
            json!({"error": {"code": code, "message": self.to_string(), "request_id": request_id}});
        let mut response = (status, Json(body)).into_response();
        let headers = response.headers_mut();
        match self {
            ApiError::Unauthorized => {
                headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
            }
            ApiError::RateLimited { retry_after_secs } | ApiError::Busy { retry_after_secs } => {
                headers.insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
            }
            _ => {}
        }
        response
    }
}

tokio::task_local! {
    /// The id of the request being handled, set by the request middleware (`lib.rs`).
    pub static REQUEST_ID: String;
}

/// The variant of a store error: what the log gets, never the error's text.
pub fn store_error_kind(error: &StoreError) -> &'static str {
    match error {
        StoreError::DoesNotExist { .. } => "does_not_exist",
        StoreError::MultipleObjectsReturned { .. } => "multiple_objects_returned",
        StoreError::Backend(_) => "backend",
        StoreError::Conflict(_) => "conflict",
        StoreError::ForeignKey(_) => "foreign_key",
        StoreError::Constraint(_) => "constraint",
        StoreError::Refused(_) => "refused",
        StoreError::NotCached { .. } => "not_cached",
        StoreError::Query(_) => "query",
        StoreError::Unavailable(_) => "unavailable",
        StoreError::RateLimited { .. } => "rate_limited",
        StoreError::Stale { .. } => "stale",
        _ => "other",
    }
}
